#[derive(Clone)]
pub struct SequenceClipUi {
    pub path: PathBuf,
    pub file_name: String,
    pub in_point: f64,
    pub out_point: f64,
    pub effect_regions: Vec<EffectRegionUi>,
    pub fps: f64,
    pub width: u32,
    pub height: u32,
    pub transition_type: String,
    pub transition_duration: f64,
    pub fade_in: f64,
    pub fade_out: f64,
    pub is_image: bool,
}

impl SequenceClipUi {
    pub fn to_clip_input(&self) -> crate::sequence::SequenceClipInput {
        let regions = self
            .effect_regions
            .iter()
            .map(|r| r.to_pixel_region(self.width, self.height, self.in_point))
            .collect();
        let has_audio = if self.is_image {
            false
        } else {
            crate::probe::probe_video(&self.path.to_string_lossy())
                .map(|p| p.has_audio)
                .unwrap_or(true)
        };
        crate::sequence::SequenceClipInput {
            input: self.path.to_string_lossy().to_string(),
            start: self.in_point,
            end: self.out_point,
            has_audio,
            is_image: self.is_image,
            fps: self.fps,
            effect_regions: regions,
            transition_duration: self.transition_duration,
            transition_type: self.transition_type.clone(),
            fade_in: self.fade_in,
            fade_out: self.fade_out,
        }
    }

    pub fn to_data(&self) -> crate::project::SequenceClipData {
        crate::project::SequenceClipData {
            path: self.path.to_string_lossy().to_string(),
            file_name: self.file_name.clone(),
            in_point: self.in_point,
            out_point: self.out_point,
            effect_regions: self.effect_regions.iter().map(|r| r.to_data()).collect(),
            fps: self.fps,
            width: self.width,
            height: self.height,
            transition_type: self.transition_type.clone(),
            transition_duration: self.transition_duration,
            fade_in: self.fade_in,
            fade_out: self.fade_out,
            is_image: self.is_image,
        }
    }

    pub fn from_data(data: &crate::project::SequenceClipData) -> Self {
        Self {
            path: PathBuf::from(&data.path),
            file_name: data.file_name.clone(),
            in_point: data.in_point,
            out_point: data.out_point,
            effect_regions: data.effect_regions.iter().map(EffectRegionUi::from_data).collect(),
            fps: data.fps,
            width: data.width,
            height: data.height,
            transition_type: data.transition_type.clone(),
            transition_duration: data.transition_duration,
            fade_in: data.fade_in,
            fade_out: data.fade_out,
            is_image: data.is_image,
        }
    }
}
use crate::effects::RegionShape;
use crate::media;
use crate::player::Player;
use std::path::PathBuf;
use std::sync::mpsc;

/// 自動追跡の1点。座標・サイズは動画サイズに対する比率(0〜1)。TSの`TrackKeyframe`相当。
#[derive(Debug, Clone, Copy)]
pub struct TrackKeyframeUi {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// エフェクト範囲。座標・サイズは動画サイズに対する比率(0〜1)で保持し、`effects::EffectRegion`
/// (ピクセル座標)へは書き出し・プレビュー生成の直前に変換する。
#[derive(Clone)]
pub struct EffectRegionUi {
    pub shape: RegionShape,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub effect: String,
    pub intensity: f64,
    pub track: Option<Vec<TrackKeyframeUi>>,
    pub start_time: Option<f64>,
    pub end_time: Option<f64>,
}

impl EffectRegionUi {
    /// 指定時刻(絶対秒数)での比率座標 `(x, y, width, height)` を返す。
    /// `track` が存在する場合は区分線形補間し、存在しない場合は初期固定座標を返す。
    pub fn get_bounds_at(&self, time: f64) -> (f64, f64, f64, f64) {
        let Some(track) = &self.track else {
            return (self.x, self.y, self.width, self.height);
        };
        if track.is_empty() {
            return (self.x, self.y, self.width, self.height);
        }
        let last = &track[track.len() - 1];

        if track.len() == 1 || time <= track[0].t {
            let k0 = &track[0];
            (k0.x, k0.y, k0.width, k0.height)
        } else if time >= last.t {
            (last.x, last.y, last.width, last.height)
        } else {
            let mut res = (self.x, self.y, self.width, self.height);
            for window in track.windows(2) {
                let k0 = &window[0];
                let k1 = &window[1];
                if time >= k0.t && time <= k1.t {
                    let dt = k1.t - k0.t;
                    let ratio = if dt <= 0.0 { 0.0 } else { (time - k0.t) / dt };
                    let lerp = |a: f64, b: f64| a + (b - a) * ratio;
                    res = (
                        lerp(k0.x, k1.x),
                        lerp(k0.y, k1.y),
                        lerp(k0.width, k1.width),
                        lerp(k0.height, k1.height),
                    );
                    break;
                }
            }
            res
        }
    }

    pub fn to_pixel_region(&self, video_w: u32, video_h: u32, _time_offset_for_track: f64) -> crate::effects::EffectRegion {
        let track = self.track.as_ref().map(|kfs| {
            kfs.iter()
                .map(|k| crate::effects::TrackKeyframe {
                    t: k.t,
                    x: k.x * video_w as f64,
                    y: k.y * video_h as f64,
                    width: k.width * video_w as f64,
                    height: k.height * video_h as f64,
                })
                .collect()
        });
        crate::effects::EffectRegion {
            x: (self.x * video_w as f64).round() as u32,
            y: (self.y * video_h as f64).round() as u32,
            width: (self.width * video_w as f64).round().max(1.0) as u32,
            height: (self.height * video_h as f64).round().max(1.0) as u32,
            effect: self.effect.clone(),
            intensity: self.intensity,
            shape: self.shape,
            track,
            start_time: self.start_time,
            end_time: self.end_time,
        }
    }

    pub fn to_data(&self) -> crate::project::EffectRegionData {
        let shape = match self.shape {
            RegionShape::Rectangle => "rectangle".to_string(),
            RegionShape::Ellipse => "ellipse".to_string(),
        };
        let track = self.track.as_ref().map(|kfs| {
            kfs.iter()
                .map(|k| crate::project::TrackKeyframeData {
                    t: k.t,
                    x: k.x,
                    y: k.y,
                    width: k.width,
                    height: k.height,
                })
                .collect()
        });
        crate::project::EffectRegionData {
            shape,
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
            effect: self.effect.clone(),
            intensity: self.intensity,
            track,
            start_time: self.start_time,
            end_time: self.end_time,
        }
    }

    pub fn from_data(data: &crate::project::EffectRegionData) -> Self {
        let shape = match data.shape.as_str() {
            "ellipse" => RegionShape::Ellipse,
            _ => RegionShape::Rectangle,
        };
        let track = data.track.as_ref().map(|kfs| {
            kfs.iter()
                .map(|k| TrackKeyframeUi {
                    t: k.t,
                    x: k.x,
                    y: k.y,
                    width: k.width,
                    height: k.height,
                })
                .collect()
        });
        Self {
            shape,
            x: data.x,
            y: data.y,
            width: data.width,
            height: data.height,
            effect: data.effect.clone(),
            intensity: data.intensity,
            track,
            start_time: data.start_time,
            end_time: data.end_time,
        }
    }
}

pub(crate) enum ExportMsg {
    Progress(f64, f64),
    Done(Result<(), String>),
}

pub(crate) enum TrackingMsg {
    Done(usize, Result<Vec<TrackKeyframeUi>, String>),
}

pub struct KotovideoApp {
    // --- ファイルブラウザ ---
    pub(crate) work_dir: Option<PathBuf>,
    pub(crate) selected_file: Option<PathBuf>,

    // --- 再生 ---
    pub(crate) player: Option<Player>,
    /// 現在フレームに近似ぼかし/モザイクを適用してアップロードしたテクスチャ
    /// (`player.current_frame()`の生データそのものではなく、`approx_effect`後処理を経たもの)。
    pub(crate) live_texture: Option<egui::TextureHandle>,
    pub(crate) load_error: Option<String>,
    pub(crate) in_point: Option<f64>,
    pub(crate) out_point: Option<f64>,

    // --- エフェクト範囲 ---
    pub(crate) effect_regions: Vec<EffectRegionUi>,
    pub(crate) next_effect: String,
    pub(crate) next_intensity: f64,
    pub(crate) region_shape: RegionShape,
    pub(crate) track_search_radius: i64,
    pub(crate) drag_start: Option<egui::Pos2>,
    pub(crate) selecting_region: bool,
    pub(crate) tracking_in_progress: Option<usize>,
    pub(crate) tracking_rx: Option<mpsc::Receiver<TrackingMsg>>,
    pub(crate) tracking_error: Option<String>,

    // --- シーケンス編集 ---
    pub(crate) sequence_clips: Vec<SequenceClipUi>,
    pub(crate) bgm_path: Option<PathBuf>,
    pub(crate) bgm_volume: f32,
    pub(crate) video_volume: f32,
    pub(crate) bottom_pane_height: f32,
    pub(crate) sequence_exporting: bool,
    pub(crate) sequence_export_progress: Option<(f64, f64)>,
    pub(crate) sequence_export_result: Option<Result<String, String>>,
    pub(crate) sequence_export_rx: Option<mpsc::Receiver<ExportMsg>>,

    // --- 書き出し解像度・FPS設定 ---
    pub(crate) export_res_preset: String,
    pub(crate) export_custom_width: u32,
    pub(crate) export_custom_height: u32,
    pub(crate) export_fps_preset: String,
    pub(crate) export_custom_fps: f64,

    // --- サムネイル非同期ロード ---
    pub(crate) thumbnails: std::collections::HashMap<(PathBuf, u64), egui::TextureHandle>,
    pub(crate) thumbnail_tx: mpsc::Sender<((PathBuf, u64), Vec<u8>, u32, u32)>,
    pub(crate) thumbnail_rx: mpsc::Receiver<((PathBuf, u64), Vec<u8>, u32, u32)>,
    pub(crate) requested_thumbnails: std::collections::HashSet<(PathBuf, u64)>,
}

impl Default for KotovideoApp {
    fn default() -> Self {
        let settings = crate::settings::load_settings().unwrap_or_default();
        let work_dir = settings
            .last_work_dir
            .map(PathBuf::from)
            .or_else(|| crate::fs_tree::get_startup_dir().map(PathBuf::from));

        let (tx, rx) = mpsc::channel();

        Self {
            work_dir,
            selected_file: None,
            player: None,
            live_texture: None,
            load_error: None,
            in_point: None,
            out_point: None,
            effect_regions: Vec::new(),
            next_effect: settings.default_effect,
            next_intensity: settings.default_intensity,
            region_shape: RegionShape::Rectangle,
            track_search_radius: settings.track_search_radius,
            drag_start: None,
            selecting_region: false,
            tracking_in_progress: None,
            tracking_rx: None,
            tracking_error: None,
            sequence_clips: Vec::new(),
            bgm_path: None,
            bgm_volume: 1.0,
            video_volume: 1.0,
            bottom_pane_height: 420.0,
            sequence_exporting: false,
            sequence_export_progress: None,
            sequence_export_result: None,
            sequence_export_rx: None,
            export_res_preset: "1080p".to_string(),
            export_custom_width: 1920,
            export_custom_height: 1080,
            export_fps_preset: "30".to_string(),
            export_custom_fps: 30.0,
            thumbnails: std::collections::HashMap::new(),
            thumbnail_tx: tx,
            thumbnail_rx: rx,
            requested_thumbnails: std::collections::HashSet::new(),
        }
    }
}

impl KotovideoApp {
    pub(crate) fn select_file(&mut self, path: PathBuf) {
        self.selected_file = Some(path.clone());
        self.load_error = None;
        self.in_point = None;
        self.out_point = None;
        self.effect_regions.clear();

        match Player::open(&path.to_string_lossy()) {
            Ok(player) => {
                self.out_point = Some(player.duration);
                self.in_point = Some(0.0);
                self.player = Some(player);
            }
            Err(e) => {
                self.load_error = Some(e);
                self.player = None;
            }
        }
    }

    pub(crate) fn poll_tracking(&mut self) {
        let Some(rx) = &self.tracking_rx else { return };
        let mut done = None;
        while let Ok(msg) = rx.try_recv() {
            match msg {
                TrackingMsg::Done(idx, result) => done = Some((idx, result)),
            }
        }
        if let Some((idx, result)) = done {
            self.tracking_in_progress = None;
            self.tracking_rx = None;
            match result {
                Ok(kfs) => {
                    if idx < self.effect_regions.len() {
                        self.effect_regions[idx].track = Some(kfs);
                    }
                }
                Err(e) => {
                    self.tracking_error = Some(e);
                }
            }
        }
    }

    pub(crate) fn start_tracking(&mut self, region_index: usize) {
        let Some(path) = self.selected_file.clone() else { return };
        let Some(player) = &self.player else { return };
        let Some(region) = self.effect_regions.get(region_index) else { return };

        let start_time = player.current_time;
        let end_time = self.out_point.unwrap_or(player.duration);
        let video_w = player.width;
        let video_h = player.height;
        let search_radius = self.track_search_radius;

        let region_x = (region.x * video_w as f64).round() as u32;
        let region_y = (region.y * video_h as f64).round() as u32;
        let region_w = (region.width * video_w as f64).round().max(1.0) as u32;
        let region_h = (region.height * video_h as f64).round().max(1.0) as u32;

        let (tx, rx) = mpsc::channel();
        self.tracking_rx = Some(rx);
        self.tracking_in_progress = Some(region_index);
        self.tracking_error = None;

        std::thread::spawn(move || {
            let path_str = path.to_string_lossy().to_string();
            let result = media::track_region(
                &path_str,
                start_time,
                end_time,
                region_x,
                region_y,
                region_w,
                region_h,
                search_radius,
            )
            .map(|kfs| {
                kfs.into_iter()
                    .map(|k| TrackKeyframeUi {
                        t: k.t,
                        x: (k.x / video_w as f64).clamp(0.0, 1.0),
                        y: (k.y / video_h as f64).clamp(0.0, 1.0),
                        width: (k.width / video_w as f64).clamp(0.01, 1.0),
                        height: (k.height / video_h as f64).clamp(0.01, 1.0),
                    })
                    .collect()
            });
            let _ = tx.send(TrackingMsg::Done(region_index, result));
        });
    }

    pub(crate) fn add_current_to_sequence(&mut self) {
        let Some(path) = self.selected_file.clone() else { return };
        let Some(player) = &self.player else { return };
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "clip.mp4".to_string());

        let mut in_p = self.in_point.unwrap_or(0.0).clamp(0.0, player.duration);
        let mut out_p = self.out_point.unwrap_or(player.duration).clamp(0.0, player.duration);

        if out_p <= in_p + 0.05 {
            if in_p + 0.1 <= player.duration {
                out_p = (in_p + 0.1).min(player.duration);
            } else {
                in_p = (out_p - 0.1).max(0.0);
            }
        }

        let clip = SequenceClipUi {
            path,
            file_name,
            in_point: in_p,
            out_point: out_p,
            effect_regions: self.effect_regions.clone(),
            fps: player.fps,
            width: player.width,
            height: player.height,
            transition_type: "fade".to_string(),
            transition_duration: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            is_image: player.is_image,
        };
        self.sequence_clips.push(clip);
    }

    pub(crate) fn poll_sequence_export(&mut self) {
        let Some(rx) = &self.sequence_export_rx else { return };
        let mut done = None;
        while let Ok(msg) = rx.try_recv() {
            match msg {
                ExportMsg::Progress(p, t) => self.sequence_export_progress = Some((p, t)),
                ExportMsg::Done(result) => done = Some(result),
            }
        }
        if let Some(result) = done {
            self.sequence_exporting = false;
            self.sequence_export_rx = None;
            self.sequence_export_result = Some(match result {
                Ok(()) => Ok("シーケンスの書き出しが完了しました".to_string()),
                Err(e) => Err(e),
            });
        }
    }

    pub(crate) fn get_export_target_params(&self) -> (u32, u32, f64) {
        let first = self.sequence_clips.first();
        let (first_w, first_h, first_fps) = first
            .map(|c| (c.width, c.height, c.fps))
            .unwrap_or((1920, 1080, 30.0));

        let (w, h) = match self.export_res_preset.as_str() {
            "1080p" => (1920, 1080),
            "720p" => (1280, 720),
            "4k" => (3840, 2160),
            "sd" => (640, 360),
            "first" => (first_w, first_h),
            "custom" => (self.export_custom_width.max(16), self.export_custom_height.max(16)),
            _ => (1920, 1080),
        };

        let fps = match self.export_fps_preset.as_str() {
            "30" => 30.0,
            "60" => 60.0,
            "24" => 24.0,
            "first" => first_fps,
            "custom" => self.export_custom_fps.clamp(1.0, 120.0),
            _ => 30.0,
        };

        let w_even = (w / 2) * 2;
        let h_even = (h / 2) * 2;

        (w_even.max(2), h_even.max(2), fps)
    }

    pub(crate) fn export_current_frame_image(&mut self, output_path: String) -> Result<(), String> {
        let Some(path) = self.selected_file.as_ref() else {
            return Err("ファイルが選択されていません".to_string());
        };
        let Some(player) = self.player.as_ref() else {
            return Err("プレイヤーが初期化されていません".to_string());
        };

        let current_time = player.current_time;
        let path_str = path.to_string_lossy().to_string();

        if player.is_image || crate::fs_tree::is_image_file(&path_str) {
            let img = image::open(&path_str).map_err(|e| format!("画像を開けませんでした: {e}"))?.to_rgba8();
            let (src_w, src_h) = img.dimensions();
            let mut raw_rgba = img.into_raw();
            for region in &self.effect_regions {
                let pixel_region = region.to_pixel_region(src_w, src_h, 0.0);
                let rx = (pixel_region.x as u32).min(src_w);
                let ry = (pixel_region.y as u32).min(src_h);
                let rw = (pixel_region.width as u32).min(src_w.saturating_sub(rx));
                let rh = (pixel_region.height as u32).min(src_h.saturating_sub(ry));
                if rw > 0 && rh > 0 {
                    crate::approx_effect::apply_region(
                        &mut raw_rgba,
                        src_w,
                        src_h,
                        rx,
                        ry,
                        rw,
                        rh,
                        &pixel_region.effect,
                        pixel_region.intensity,
                    );
                }
            }
            return media::save_frame_as_image(&raw_rgba, src_w, src_h, &output_path);
        }

        if self.effect_regions.is_empty() {
            if let Some(frame) = player.current_frame() {
                media::save_frame_as_image(&frame.rgba, frame.width, frame.height, &output_path)
            } else {
                let frame = media::render_effect_preview(&path_str, current_time, &[], player.fps)?;
                media::save_frame_as_image(&frame.rgba, frame.width, frame.height, &output_path)
            }
        } else {
            let regions: Vec<crate::effects::EffectRegion> = self
                .effect_regions
                .iter()
                .map(|r| r.to_pixel_region(player.width, player.height, 0.0))
                .collect();
            let frame = media::render_effect_preview(&path_str, current_time, &regions, player.fps)?;
            media::save_frame_as_image(&frame.rgba, frame.width, frame.height, &output_path)
        }
    }

    pub(crate) fn start_sequence_export(&mut self, output: String) {
        if self.sequence_clips.is_empty() { return; }
        let (target_w, target_h, target_fps) = self.get_export_target_params();

        let inputs: Vec<crate::sequence::SequenceClipInput> =
            self.sequence_clips.iter().map(|c| c.to_clip_input()).collect();

        let (tx, rx) = mpsc::channel();
        self.sequence_export_rx = Some(rx);
        self.sequence_exporting = true;
        self.sequence_export_progress = None;
        self.sequence_export_result = None;

        std::thread::spawn(move || {
            let tx_progress = tx.clone();
            let result = crate::sequence_export::export_sequence(
                &inputs,
                &output,
                target_w,
                target_h,
                target_fps,
                move |p| {
                    let _ = tx_progress.send(ExportMsg::Progress(p.processed_seconds, p.total_seconds));
                },
            );
            let _ = tx.send(ExportMsg::Done(result));
        });
    }

    pub(crate) fn save_project_file(&self, path: &PathBuf) -> Result<(), String> {
        let data = crate::project::ProjectData {
            version: 1,
            selected_file: self.selected_file.as_ref().map(|p| p.to_string_lossy().to_string()),
            in_point: self.in_point,
            out_point: self.out_point,
            effect_regions: self.effect_regions.iter().map(|r| r.to_data()).collect(),
            sequence_clips: self.sequence_clips.iter().map(|c| c.to_data()).collect(),
        };
        crate::project::save_project(path, &data)
    }

    pub(crate) fn load_project_file(&mut self, path: &PathBuf) -> Result<(), String> {
        let data = crate::project::load_project(path)?;
        if let Some(file_str) = &data.selected_file {
            let video_path = PathBuf::from(file_str);
            if video_path.exists() {
                self.select_file(video_path);
            }
        }
        self.in_point = data.in_point;
        self.out_point = data.out_point;
        self.effect_regions = data.effect_regions.iter().map(EffectRegionUi::from_data).collect();
        self.sequence_clips = data.sequence_clips.iter().map(SequenceClipUi::from_data).collect();
        Ok(())
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::Space) {
                if let Some(p) = self.player.as_mut() {
                    p.toggle_play();
                }
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::K) {
                if let Some(p) = self.player.as_mut() {
                    p.pause();
                }
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::L) {
                if let Some(p) = self.player.as_mut() {
                    p.play_or_speedup();
                }
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::J) {
                if let Some(p) = self.player.as_mut() {
                    p.rewind_or_speedup();
                }
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) {
                if let Some(p) = self.player.as_mut() {
                    p.pause();
                    let _ = p.step_frames(-1);
                }
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) {
                if let Some(p) = self.player.as_mut() {
                    p.pause();
                    let _ = p.step_frames(1);
                }
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::I) {
                if let Some(p) = self.player.as_ref() {
                    self.in_point = Some(p.current_time);
                }
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::O) {
                if let Some(p) = self.player.as_ref() {
                    self.out_point = Some(p.current_time);
                }
            }
        });
    }
    pub(crate) fn request_thumbnail_at(&mut self, path: PathBuf, time: f64) {
        let ms = (time.max(0.0) * 1000.0) as u64;
        let key = (path.clone(), ms);
        if self.requested_thumbnails.contains(&key) || self.thumbnails.contains_key(&key) {
            return;
        }
        self.requested_thumbnails.insert(key.clone());
        let tx = self.thumbnail_tx.clone();

        std::thread::spawn(move || {
            if let Ok((rgba, w, h)) = media::extract_thumbnail_at_time(&path.to_string_lossy(), time, 64, 36) {
                let _ = tx.send((key, rgba, w, h));
            }
        });
    }

    pub(crate) fn request_thumbnail(&mut self, path: PathBuf) {
        self.request_thumbnail_at(path, 0.0);
    }

    pub(crate) fn poll_thumbnails(&mut self, ctx: &egui::Context) {
        let mut loaded = false;
        while let Ok((key, rgba, w, h)) = self.thumbnail_rx.try_recv() {
            let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            let tex = ctx.load_texture(
                format!("thumb-{}-{}", key.0.to_string_lossy(), key.1),
                image,
                egui::TextureOptions::LINEAR,
            );
            self.thumbnails.insert(key, tex);
            loaded = true;
        }
        if loaded {
            ctx.request_repaint();
        }
    }

    pub(crate) fn save_app_settings(&self) {
        let settings = crate::settings::Settings {
            last_work_dir: self.work_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
            default_effect: self.next_effect.clone(),
            default_intensity: self.next_intensity,
            track_search_radius: self.track_search_radius,
            source_pane_width: 260.0,
            export_pane_width: 340.0,
        };
        let _ = crate::settings::save_settings(&settings);
    }
}

impl eframe::App for KotovideoApp {
    fn on_exit(&mut self) {
        self.save_app_settings();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_thumbnails(ui.ctx());
        self.poll_tracking();
        self.poll_sequence_export();
        self.handle_shortcuts(ui.ctx());

        egui::Panel::left("source_pane").resizable(true).default_size(260.0).show(ui, |ui| {
            self.source_pane_ui(ui);
        });

        egui::Panel::right("export_pane").resizable(true).default_size(340.0).show(ui, |ui| {
            self.export_pane_ui(ui);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            self.preview_pane_ui(ui);
        });

        if self.player.as_ref().map(|p| p.playing).unwrap_or(false)
            || self.sequence_exporting
            || self.tracking_in_progress.is_some()
        {
            ui.ctx().request_repaint();
        }
    }
}
