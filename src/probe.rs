use ffmpeg_next as ffmpeg;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoProbeInfo {
    pub duration: f64,
    pub fps: f64,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    pub is_image: bool,
}

/// `r_frame_rate`相当(`Stream::rate()`)の分数をfpsの浮動小数点数に変換する。
fn fps_from_rational(r: ffmpeg::Rational) -> Option<f64> {
    if r.denominator() == 0 {
        return None;
    }
    Some(r.numerator() as f64 / r.denominator() as f64)
}

/// 動画または静止画像ファイルの長さ・fps・解像度・音声有無を取得する。
pub fn probe_video(path: &str) -> Result<VideoProbeInfo, String> {
    if crate::fs_tree::is_image_file(path) {
        if let Ok((width, height)) = image::image_dimensions(path) {
            return Ok(VideoProbeInfo {
                duration: 3.0,
                fps: 30.0,
                width,
                height,
                has_audio: false,
                is_image: true,
            });
        }
    }

    ffmpeg::init().map_err(|e| format!("ffmpegの初期化に失敗しました: {e}"))?;

    let ictx = ffmpeg::format::input(path).map_err(|e| format!("動画を開けませんでした: {e}"))?;

    let stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| "映像ストリームが見つかりません".to_string())?;

    let decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
        .map_err(|e| format!("デコーダの初期化に失敗しました: {e}"))?
        .decoder()
        .video()
        .map_err(|e| format!("映像デコーダを開けませんでした: {e}"))?;

    let fps = fps_from_rational(stream.rate()).ok_or_else(|| "フレームレートを取得できませんでした".to_string())?;

    let has_audio = ictx.streams().best(ffmpeg::media::Type::Audio).is_some();

    let duration_av = ictx.duration();
    if duration_av <= 0 {
        return Err("動画の長さを取得できませんでした".to_string());
    }
    let duration = duration_av as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE);

    Ok(VideoProbeInfo {
        duration,
        fps,
        width: decoder.width(),
        height: decoder.height(),
        has_audio,
        is_image: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_integer_frame_rate() {
        assert_eq!(fps_from_rational(ffmpeg::Rational(30, 1)), Some(30.0));
    }

    #[test]
    fn parses_fractional_frame_rate() {
        let fps = fps_from_rational(ffmpeg::Rational(30000, 1001)).unwrap();
        assert!((fps - 29.97).abs() < 0.01);
    }

    #[test]
    fn rejects_zero_denominator() {
        assert_eq!(fps_from_rational(ffmpeg::Rational(30, 0)), None);
    }
}
