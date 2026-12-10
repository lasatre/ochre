//! The microphone, on its own thread (T3's `browserPcmCapture.ts`, with WASAPI through `cpal`
//! in place of the browser's capture): mono 16 kHz audio, a level for the waveform every 50 ms,
//! and an error when the device goes away.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::dictation::{AudioEvent, AudioSource, ErrorCode, SourceError};
use crate::mic::Microphone;
use crate::resample::{Meter, Resampler, mix_to_mono};

/// The audio inputs the system reports now (T3's `listAudioInputs`).
pub fn list_microphones() -> Result<Vec<Microphone>, String> {
    let host = cpal::default_host();
    let devices = host.input_devices().map_err(|e| e.to_string())?;
    let mut out: Vec<Microphone> = Vec::new();
    for device in devices {
        let (Ok(id), Ok(description)) = (device.id(), device.description()) else {
            continue;
        };
        let label = description.name().to_owned();
        if !label.is_empty() && !out.iter().any(|m| m.id == id.to_string()) {
            out.push(Microphone {
                id: id.to_string(),
                label,
            });
        }
    }
    Ok(out)
}

fn find_device(id: Option<&str>) -> Result<cpal::Device, SourceError> {
    let host = cpal::default_host();
    if let Some(wanted) = id {
        let found = host.input_devices().ok().and_then(|mut devices| {
            devices.find(|d| d.id().is_ok_and(|device| device.to_string() == wanted))
        });
        // An unplugged choice falls back to the system default, as T3's does.
        if let Some(device) = found {
            return Ok(device);
        }
    }
    host.default_input_device().ok_or(SourceError {
        message: "No microphone found.".into(),
        code: ErrorCode::StartFailed,
    })
}

fn classify(error: &cpal::Error) -> SourceError {
    match error.kind() {
        cpal::ErrorKind::PermissionDenied => SourceError {
            message: "Microphone access is required for voice input.".into(),
            code: ErrorCode::MicrophoneBlocked,
        },
        cpal::ErrorKind::DeviceNotAvailable => SourceError {
            message: "The microphone disconnected.".into(),
            code: ErrorCode::MicrophoneDisconnected,
        },
        _ => SourceError {
            message: "Microphone processing failed.".into(),
            code: ErrorCode::MicrophoneFailed,
        },
    }
}

/// The real microphone.
#[derive(Default)]
pub struct Microphones {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl AudioSource for Microphones {
    fn start(&mut self, device: Option<&str>) -> Result<Receiver<AudioEvent>, SourceError> {
        self.stop();
        let (events, receiver) = channel();
        let (ready_tx, ready_rx) = channel::<Result<(), SourceError>>();
        let (stop_tx, stop_rx) = channel::<()>();
        let device = device.map(str::to_owned);
        let thread = std::thread::Builder::new()
            .name("ochre-microphone".into())
            .spawn(move || {
                // The stream stays on this thread; it is not `Send` everywhere.
                let stream = match open(device.as_deref(), events.clone()) {
                    Ok(stream) => stream,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                let _ = stop_rx.recv();
                drop(stream);
            })
            .map_err(|e| SourceError {
                message: e.to_string(),
                code: ErrorCode::StartFailed,
            })?;
        match ready_rx.recv() {
            Ok(Ok(())) => {
                self.stop = Some(stop_tx);
                self.thread = Some(thread);
                Ok(receiver)
            }
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => Err(SourceError {
                message: "Could not start voice recording.".into(),
                code: ErrorCode::StartFailed,
            }),
        }
    }

    fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Microphones {
    fn drop(&mut self) {
        self.stop();
    }
}

fn open(device: Option<&str>, events: Sender<AudioEvent>) -> Result<cpal::Stream, SourceError> {
    let device = find_device(device)?;
    let supported = device.default_input_config().map_err(|e| classify(&e))?;
    let rate = supported.sample_rate();
    let channels = usize::from(supported.channels());
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let resampler = Resampler::new(rate).ok_or(SourceError {
        message: "Microphone sample rate must be at least 16 kHz.".into(),
        code: ErrorCode::StartFailed,
    })?;
    let mut pipeline = Pipeline {
        channels,
        resampler,
        meter: Meter::new(rate),
        events: events.clone(),
    };
    let failed = events;
    let on_error = move |error: cpal::Error| {
        // A reroute to a new default device keeps the stream alive.
        if matches!(
            error.kind(),
            cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::Xrun
        ) {
            return;
        }
        let source = classify(&error);
        let _ = failed.send(AudioEvent::Failed(source));
    };
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _: &cpal::InputCallbackInfo| pipeline.push(data.iter().copied()),
            on_error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream(
            config,
            move |data: &[i16], _: &cpal::InputCallbackInfo| {
                pipeline.push(data.iter().map(|s| f32::from(*s) / 32768.0))
            },
            on_error,
            None,
        ),
        cpal::SampleFormat::U16 => device.build_input_stream(
            config,
            move |data: &[u16], _: &cpal::InputCallbackInfo| {
                pipeline.push(data.iter().map(|s| (f32::from(*s) - 32768.0) / 32768.0))
            },
            on_error,
            None,
        ),
        cpal::SampleFormat::I32 => device.build_input_stream(
            config,
            move |data: &[i32], _: &cpal::InputCallbackInfo| {
                pipeline.push(
                    data.iter()
                        .map(|s| (f64::from(*s) / 2_147_483_648.0) as f32),
                )
            },
            on_error,
            None,
        ),
        other => {
            return Err(SourceError {
                message: format!("Unsupported sample format '{other}'"),
                code: ErrorCode::StartFailed,
            });
        }
    }
    .map_err(|e| classify(&e))?;
    stream.play().map_err(|e| classify(&e))?;
    Ok(stream)
}

/// Device blocks to 16 kHz mono chunks and levels.
struct Pipeline {
    channels: usize,
    resampler: Resampler,
    meter: Meter,
    events: Sender<AudioEvent>,
}

impl Pipeline {
    fn push(&mut self, frames: impl Iterator<Item = f32>) {
        let interleaved: Vec<f32> = frames.collect();
        let mono = mix_to_mono(&interleaved, self.channels);
        for level in self.meter.push(&mono) {
            let _ = self.events.send(AudioEvent::Level(level));
        }
        let resampled = self.resampler.push(&mono);
        if !resampled.is_empty() {
            let _ = self.events.send(AudioEvent::Samples(resampled));
        }
    }
}
