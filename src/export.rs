pub fn validate_range(start: f64, end: f64) -> Result<f64, String> {
    if end <= start {
        return Err("OUT点はIN点より後である必要があります".to_string());
    }
    Ok(end - start)
}

// NOTE: 元のTauri版にあった `run_ffmpeg_export`/`ProgressAccumulator`(ffmpegサブプロセスの
// `-progress pipe:1` 出力をテキストとしてパースしていた部分)はここでは移植しない。
// マイルストーン5でffmpeg-nextによるエンコードに置き換え、エンコード済みパケットの
// タイムスタンプから直接進捗(経過秒数)を計算する形にする(テキストパースが丸ごと不要になる)。

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportFormat {
    Mp4,
    Gif {
        fps: u32,
        scale_percent: u32,
    },
}

pub fn build_gif_filter_spec(
    base_filter: &str,
    in_label: &str,
    out_label: &str,
    fps: u32,
    scale_percent: u32,
) -> String {
    let fps = fps.clamp(1, 60);
    let scale_ratio = (scale_percent as f64 / 100.0).clamp(0.1, 1.0);
    format!(
        "{base_filter}; [{in_label}]fps={fps},scale=iw*{scale_ratio:.2}:-1:flags=lanczos,split[s0][s1]; [s0]palettegen=stats_mode=full[p]; [s1][p]paletteuse=dither=sierra2_4a[{out_label}]"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_duration_for_valid_range() {
        assert_eq!(validate_range(1.0, 3.5), Ok(2.5));
    }

    #[test]
    fn rejects_out_point_before_in_point() {
        assert!(validate_range(3.0, 1.0).is_err());
    }

    #[test]
    fn rejects_equal_in_out_points() {
        assert!(validate_range(2.0, 2.0).is_err());
    }

    #[test]
    fn builds_gif_filter_spec_with_palette() {
        let spec = build_gif_filter_spec("null [raw_out]", "raw_out", "out", 15, 75);
        assert!(spec.contains("fps=15"));
        assert!(spec.contains("palettegen"));
        assert!(spec.contains("paletteuse"));
    }
}
