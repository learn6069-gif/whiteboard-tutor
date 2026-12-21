//! Narration playback. Compiled to a silent stub when the `tts` feature is off.

#[cfg(feature = "tts")]
mod imp {
    use std::io::Cursor;

    pub struct Audio {
        _sink: rodio::stream::MixerDeviceSink,
        player: rodio::Player,
    }

    impl Audio {
        pub fn new() -> Option<Audio> {
            let mut sink = rodio::DeviceSinkBuilder::open_default_sink().ok()?;
sink.log_on_drop(false);
            let player = rodio::Player::connect_new(sink.mixer());
            Some(Audio { _sink: sink, player })
        }

        /// Replace whatever is playing with this mp3.
        pub fn play(&self, mp3: Vec<u8>) -> Result<(), String> {
            let dec = rodio::Decoder::try_from(Cursor::new(mp3)).map_err(|e| e.to_string())?;
            self.player.stop();
            self.player.append(dec);
            self.player.play();
            Ok(())
        }

        pub fn stop(&self) {
            self.player.stop();
        }

        pub fn pause(&self, paused: bool) {
            if paused {
                self.player.pause();
            } else {
                self.player.play();
            }
        }

        pub fn is_playing(&self) -> bool {
            !self.player.empty() && !self.player.is_paused()
        }
    }
}

#[cfg(not(feature = "tts"))]
mod imp {
    pub struct Audio;
    impl Audio {
        pub fn new() -> Option<Audio> {
            None
        }
        pub fn play(&self, _mp3: Vec<u8>) -> Result<(), String> {
            Ok(())
        }
        pub fn stop(&self) {}
        pub fn pause(&self, _paused: bool) {}
        pub fn is_playing(&self) -> bool {
            false
        }
    }
}

pub use imp::Audio;
