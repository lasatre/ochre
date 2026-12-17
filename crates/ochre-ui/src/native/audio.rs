//! The speakers, through rodio.

use std::num::NonZero;

use crate::platform::{AudioOutput, AudioPlay};

struct Speakers(rodio::MixerDeviceSink);

struct Playing {
    player: rodio::Player,
}

pub(super) fn open() -> Option<Box<dyn AudioOutput>> {
    let device = rodio::DeviceSinkBuilder::open_default_sink().ok()?;
    Some(Box::new(Speakers(device)))
}

impl AudioOutput for Speakers {
    fn start(&self, samples: Vec<f32>, rate: u32, paused: bool) -> Box<dyn AudioPlay> {
        let source = rodio::buffer::SamplesBuffer::new(
            NonZero::<u16>::MIN,
            NonZero::<u32>::new(rate).unwrap_or(NonZero::<u32>::MIN),
            samples,
        );
        let player = rodio::Player::connect_new(self.0.mixer());
        if paused {
            player.pause();
        }
        player.append(source);
        Box::new(Playing { player })
    }
}

impl AudioPlay for Playing {
    fn finished(&self) -> bool {
        self.player.empty()
    }

    fn pause(&self) {
        self.player.pause();
    }

    fn resume(&self) {
        self.player.play();
    }

    fn stop(&self) {
        self.player.stop();
    }
}
