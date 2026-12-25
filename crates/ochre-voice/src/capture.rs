//! The microphone, on its own thread (T3's `browserPcmCapture.ts`, with WASAPI through `cpal`
//! in place of the browser's capture): mono 16 kHz audio, a level for the waveform every 50 ms,
//! and an error when the device goes away.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::dictation::{AudioEvent, AudioSource, ErrorCode, SourceError};
use crate::mic::Microphone;
use crate::resample::{Meter, Resampler, mix_to_mono};

/// Whether an input only hears what the speakers play. PulseAudio and PipeWire list one for
/// every output, and name it as the default input when no microphone is there.
fn is_monitor(device: &cpal::Device) -> bool {
    cfg!(target_os = "linux")
        && device
            .id()
            .is_ok_and(|id| id.to_string().ends_with(".monitor"))
}

/// Whether there is anything that could play or record. Linux without a sound server is ALSA,
/// which names a default device on a machine without a sound card too, and takes seconds and
/// pages of log to find out that it cannot open it.
pub fn sound_reachable() -> bool {
    #[cfg(target_os = "linux")]
    {
        let card = std::fs::read_dir("/proc/asound").is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name();
                name.to_str()
                    .and_then(|name| name.strip_prefix("card"))
                    .is_some_and(|number| number.parse::<u32>().is_ok())
            })
        });
        card || cpal::default_host().id() != cpal::HostId::Alsa
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// Whether an input belongs in the list. ALSA's own list has every plug-in and several names for
/// each microphone; the one kept converts to any format.
fn listed(id: &str) -> bool {
    !id.starts_with("alsa:")
        || id
            .strip_prefix("alsa:plughw:CARD=")
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// The audio inputs the system reports now (T3's `listAudioInputs`).
pub fn list_microphones() -> Result<Vec<Microphone>, String> {
    if !sound_reachable() {
        return Ok(Vec::new());
    }
    let host = cpal::default_host();
    let devices = host.input_devices().map_err(|e| e.to_string())?;
    let mut out: Vec<Microphone> = Vec::new();
    for device in devices {
        let (Ok(id), Ok(description)) = (device.id(), device.description()) else {
            continue;
        };
        let label = description.name().to_owned();
        if !label.is_empty()
            && listed(&id.to_string())
            && !is_monitor(&device)
            && !out.iter().any(|m| m.id == id.to_string())
        {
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
    if !sound_reachable() {
        return Err(no_microphone());
    }
    host.default_input_device()
        .filter(|device| !is_monitor(device))
        // A sound server may name none, or a monitor, while a microphone is there.
        .or_else(|| {
            let mut devices = host.input_devices().ok()?;
            devices.find(|d| !is_monitor(d) && d.id().is_ok_and(|id| listed(&id.to_string())))
        })
        .ok_or_else(no_microphone)
}

fn no_microphone() -> SourceError {
    SourceError {
        message: "No microphone found.".into(),
        code: ErrorCode::StartFailed,
    }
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
                let heard = Arc::new(AtomicBool::new(true));
                let stream = match open(device.as_deref(), events.clone(), heard.clone()) {
                    Ok(stream) => stream,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                if cfg!(target_os = "linux") {
                    watch(&stop_rx, &heard, &events);
                } else {
                    let _ = stop_rx.recv();
                }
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

/// PulseAudio and PipeWire end the stream of a microphone that goes away without a word, so a
/// microphone that delivers nothing for this many seconds counts as gone. One that is only quiet
/// delivers silence.
const GONE_AFTER: u32 = 4;

/// Waits for the end of the recording; tells when the microphone went away before.
fn watch(stop: &Receiver<()>, heard: &AtomicBool, events: &Sender<AudioEvent>) {
    let mut without = 0;
    while let Err(RecvTimeoutError::Timeout) = stop.recv_timeout(Duration::from_secs(1)) {
        without = if heard.swap(false, Ordering::Relaxed) {
            0
        } else {
            without + 1
        };
        if without == GONE_AFTER {
            let gone = cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable);
            let _ = events.send(AudioEvent::Failed(classify(&gone)));
            let _ = stop.recv();
            return;
        }
    }
}

fn open(
    device: Option<&str>,
    events: Sender<AudioEvent>,
    heard: Arc<AtomicBool>,
) -> Result<cpal::Stream, SourceError> {
    let device = find_device(device)?;
    let supported = device.default_input_config().map_err(|e| classify(&e))?;
    let rate = supported.sample_rate();
    let channels = usize::from(supported.channels());
    // A sound server converts to what is asked for; its devices may have formats not read here.
    let format = if device
        .id()
        .is_ok_and(|id| id.to_string().starts_with("pulseaudio:"))
    {
        cpal::SampleFormat::F32
    } else {
        supported.sample_format()
    };
    let config: cpal::StreamConfig = supported.into();
    let resampler = Resampler::new(rate).ok_or(SourceError {
        message: "Invalid microphone sample rate.".into(),
        code: ErrorCode::StartFailed,
    })?;
    let mut pipeline = Pipeline {
        channels,
        resampler,
        meter: Meter::new(rate),
        events: events.clone(),
        heard,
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
    /// Set by every block of sound that arrives.
    heard: Arc<AtomicBool>,
}

impl Pipeline {
    fn push(&mut self, frames: impl Iterator<Item = f32>) {
        self.heard.store(true, Ordering::Relaxed);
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

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn alsa_lists_each_card_once_and_no_plug_ins() {
        assert!(listed("alsa:plughw:CARD=1,DEV=0"));
        assert!(listed(
            "pulseaudio:alsa_input.pci-0000_00_1f.3.analog-stereo"
        ));
        for id in [
            "alsa:null",
            "alsa:default",
            "alsa:hw:CARD=1,DEV=0",
            "alsa:plughw:CARD=PCH,DEV=0",
            "alsa:sysdefault:CARD=PCH",
        ] {
            assert!(!listed(id), "{id}");
        }
    }

    #[test]
    fn a_microphone_that_delivers_nothing_is_reported_once_and_a_quiet_one_is_not() {
        let (stop, stopped) = channel();
        let (events, told) = channel();
        let heard = Arc::new(AtomicBool::new(true));
        let shared = heard.clone();
        let watching = std::thread::spawn(move || watch(&stopped, &shared, &events));
        assert!(told.recv_timeout(Duration::from_millis(3_500)).is_err());
        heard.store(true, Ordering::Relaxed);
        assert!(told.recv_timeout(Duration::from_millis(3_000)).is_err());
        let Ok(AudioEvent::Failed(error)) = told.recv_timeout(Duration::from_secs(5)) else {
            panic!("no report");
        };
        assert_eq!(error.code, ErrorCode::MicrophoneDisconnected);
        stop.send(()).unwrap();
        watching.join().unwrap();
        assert!(told.recv().is_err());
    }
}
