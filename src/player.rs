//! スクラブ/再生用のプレーヤー。`media::FrameDecoder`をラップし、簡易な再生ペーシング
//! (fpsに応じて`tick`が実フレームを進める)を行う。テクスチャへのアップロードは
//! 呼び出し側(app.rs)が担当する(近似ぼかし/モザイクを掛けてからアップロードするため)。
//! `rodio` による音声再生・シーク・ボリューム制御に対応。
use crate::media::{self, DecodedAudio, DecodedFrame};
use rodio::buffer::SamplesBuffer;
use rodio::{OutputStream, OutputStreamHandle, Sink};
use std::time::Instant;

pub struct Player {
    decoder: Option<media::FrameDecoder>,
    static_image: Option<media::DecodedFrame>,
    pub is_image: bool,
    pub width: u32,
    pub height: u32,
    pub duration: f64,
    pub fps: f64,
    #[allow(dead_code)]
    pub has_audio: bool,
    pub current_time: f64,
    pub playing: bool,
    pub playback_speed: f64,
    pub volume: f32,
    pub muted: bool,
    last_tick: Instant,
    current_frame: Option<DecodedFrame>,
    /// 前回`take_frame`が呼ばれて以降、新しいフレームが来ていれば`true`。
    dirty: bool,
    audio_data: Option<DecodedAudio>,
    _audio_stream: Option<OutputStream>,
    audio_handle: Option<OutputStreamHandle>,
    audio_sink: Option<Sink>,
}

impl Player {
    pub fn open(path: &str) -> Result<Self, String> {
        let info = crate::probe::probe_video(path)?;
        let (decoder, static_image) = if info.is_image {
            let img = media::load_image_frame(path)?;
            (None, Some(img))
        } else {
            let dec = media::FrameDecoder::open(path)?;
            (Some(dec), None)
        };

        let audio_data = if info.has_audio {
            media::decode_entire_audio(path).ok().flatten()
        } else {
            None
        };
        let (audio_stream, audio_handle, audio_sink) = match OutputStream::try_default() {
            Ok((stream, handle)) => {
                let sink = Sink::try_new(&handle).ok();
                (Some(stream), Some(handle), sink)
            }
            Err(_) => (None, None, None),
        };

        let mut player = Self {
            decoder,
            static_image,
            is_image: info.is_image,
            width: info.width,
            height: info.height,
            duration: info.duration,
            fps: info.fps,
            has_audio: info.has_audio && audio_data.is_some(),
            current_time: 0.0,
            playing: false,
            playback_speed: 1.0,
            volume: 1.0,
            muted: false,
            last_tick: Instant::now(),
            current_frame: None,
            dirty: false,
            audio_data,
            _audio_stream: audio_stream,
            audio_handle,
            audio_sink,
        };
        player.seek(0.0)?;
        Ok(player)
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        if let Some(sink) = &self.audio_sink {
            sink.set_volume(if self.muted { 0.0 } else { self.volume });
        }
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        if let Some(sink) = &self.audio_sink {
            sink.set_volume(if self.muted { 0.0 } else { self.volume });
        }
    }

    fn sync_audio(&mut self) {
        let Some(audio) = &self.audio_data else { return };
        let Some(handle) = &self.audio_handle else { return };

        if self.playing && (self.playback_speed - 1.0).abs() < 0.01 {
            // 新しいSinkを作成して現在の位置から再生
            if let Ok(sink) = Sink::try_new(handle) {
                let start_sample = (self.current_time * audio.sample_rate as f64 * audio.channels as f64) as usize;
                if start_sample < audio.samples.len() {
                    let remaining_samples = &audio.samples[start_sample..];
                    let buffer = SamplesBuffer::new(audio.channels, audio.sample_rate, remaining_samples);
                    sink.append(buffer);
                    sink.set_volume(if self.muted { 0.0 } else { self.volume });
                    sink.play();
                    self.audio_sink = Some(sink);
                } else {
                    self.audio_sink = None;
                }
            }
        } else {
            // 一時停止または倍速・逆再生時は音声を停止
            if let Some(sink) = &self.audio_sink {
                sink.stop();
            }
            self.audio_sink = None;
        }
    }

    pub fn seek(&mut self, seconds: f64) -> Result<(), String> {
        let seconds = seconds.clamp(0.0, self.duration.max(0.0));
        if let Some(img) = &self.static_image {
            self.current_time = seconds;
            self.current_frame = Some(DecodedFrame {
                rgba: img.rgba.clone(),
                width: img.width,
                height: img.height,
                pts_seconds: seconds,
            });
            self.dirty = true;
        } else if let Some(decoder) = &mut self.decoder {
            if let Some(frame) = decoder.seek_and_read(seconds)? {
                self.current_time = frame.pts_seconds;
                self.current_frame = Some(frame);
                self.dirty = true;
            } else {
                self.current_time = seconds;
            }
        } else {
            self.current_time = seconds;
        }
        self.sync_audio();
        Ok(())
    }

    pub fn step_frames(&mut self, delta: i64) -> Result<(), String> {
        let step = 1.0 / self.fps.max(1.0);
        self.seek(self.current_time + step * delta as f64)
    }

    /// 直近デコード済みのフレーム(あれば)を返す。
    pub fn current_frame(&self) -> Option<&DecodedFrame> {
        self.current_frame.as_ref()
    }

    /// 新しいフレームが来ていれば`true`を返し、フラグを下ろす(呼び出し側がテクスチャを
    /// 更新すべきタイミングの判定に使う)。
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// エフェクト変更などでテクスチャの再描画を要求する。
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn toggle_play(&mut self) {
        self.playing = !self.playing;
        self.playback_speed = 1.0;
        self.last_tick = Instant::now();
        self.sync_audio();
    }

    pub fn rewind_or_speedup(&mut self) {
        if !self.playing || self.playback_speed > 0.0 {
            self.playing = true;
            self.playback_speed = -1.0;
        } else {
            self.playback_speed = match self.playback_speed.abs() as u32 {
                1 => -2.0,
                2 => -4.0,
                4 => -6.0,
                6 => -8.0,
                _ => -1.0,
            };
        }
        self.last_tick = Instant::now();
        self.sync_audio();
    }

    pub fn play_or_speedup(&mut self) {
        if !self.playing || self.playback_speed < 0.0 {
            self.playing = true;
            self.playback_speed = 1.0;
        } else {
            self.playback_speed = match self.playback_speed as u32 {
                1 => 2.0,
                2 => 4.0,
                4 => 6.0,
                6 => 8.0,
                _ => 1.0,
            };
        }
        self.last_tick = Instant::now();
        self.sync_audio();
    }

    pub fn pause(&mut self) {
        self.playing = false;
        self.playback_speed = 1.0;
        self.sync_audio();
    }

    /// 再生中なら、fpsに応じたペースで次のフレームへ進める。`out_point`(あれば)に達したら
    /// 自動停止する。呼び出し側は`playing`の間、`ctx.request_repaint()`し続けること。
    pub fn tick(&mut self, out_point: Option<f64>) {
        if !self.playing {
            return;
        }
        let speed_abs = self.playback_speed.abs();
        let frame_duration = 1.0 / (self.fps.max(1.0) * speed_abs);
        let elapsed = self.last_tick.elapsed().as_secs_f64();
        if elapsed < frame_duration {
            return;
        }
        self.last_tick = Instant::now();

        if self.is_image {
            let target = self.current_time + (elapsed * self.playback_speed);
            let limit = out_point.unwrap_or(self.duration);
            if target >= limit || target <= 0.0 {
                self.pause();
                let _ = self.seek(if target <= 0.0 { 0.0 } else { limit });
                return;
            }
            let _ = self.seek(target);
            return;
        }

        if self.playback_speed > 0.0 {
            if speed_abs <= 1.01 {
                let Some(decoder) = &mut self.decoder else { self.pause(); return; };
                match decoder.read_frame() {
                    Ok(Some(frame)) => {
                        let limit = out_point.unwrap_or(self.duration);
                        if frame.pts_seconds >= limit {
                            self.pause();
                            return;
                        }
                        self.current_time = frame.pts_seconds;
                        self.current_frame = Some(frame);
                        self.dirty = true;
                    }
                    Ok(None) => self.pause(),
                    Err(_) => self.pause(),
                }
            } else {
                let target = self.current_time + (elapsed * self.playback_speed);
                let limit = out_point.unwrap_or(self.duration);
                if target >= limit {
                    self.pause();
                    return;
                }
                let _ = self.seek(target);
            }
        } else {
            // 逆再生 (巻き戻し)
            let target = self.current_time + (elapsed * self.playback_speed);
            if target <= 0.0 {
                self.pause();
                let _ = self.seek(0.0);
                return;
            }
            let _ = self.seek(target);
        }
    }
}
