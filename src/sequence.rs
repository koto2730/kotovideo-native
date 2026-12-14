use crate::effects::{build_filter, EffectRegion};

/// シーケンス(複数クリップを並べたタイムライン)上の1クリップ。
#[derive(Debug, Clone)]
pub struct SequenceClipInput {
    pub input: String,
    pub start: f64,
    pub end: f64,
    pub has_audio: bool,
    pub is_image: bool,
    /// このクリップ自身の(ソースファイルの)実際のfps。エフェクトのサイズ追跡マスクで
    /// `N`(フレーム番号)を秒相当に変換するために使う(シーケンス全体の`target_fps`とは別物、
    /// エフェクトはこのクリップがまだ正規化される前の生ストリームに適用されるため)。
    pub fps: f64,
    /// この範囲ごとに(effect/intensityも含めて)独立してエフェクトを持つ。空なら無効果。
    pub effect_regions: Vec<EffectRegion>,
    /// このクリップの直後、次のクリップとの間のトランジション長(秒)。
    /// 0以下は「トランジションなし(ハードカット)」を意味する。最後のクリップでは無視される。
    pub transition_duration: f64,
    /// このクリップの直後のトランジション種類(ffmpegの`xfade`フィルタの`transition`値)。
    /// 未知の値が渡された場合は`fade`にフォールバックする(不正なfilter_complexを防ぐため)。
    pub transition_type: String,
    /// クリップ開始時の動画・音声フェードイン時間(秒)。
    pub fade_in: f64,
    /// クリップ終了時の動画・音声フェードアウト時間(秒)。
    pub fade_out: f64,
}

/// トランジションが「無効(ハードカット)」時にも filter_complex 上は一律で
/// ごく短いクロスフェードとして扱うための下限値。視覚的には瞬間的なカットに見える。
pub(crate) const MIN_TRANSITION_SECONDS: f64 = 0.04;

/// UIで選択肢として提示している種類のみ許可する(未知の文字列がそのまま
/// filter_complex に渡ってffmpegの構文エラーになるのを防ぐホワイトリスト)。
const ALLOWED_TRANSITION_TYPES: &[&str] = &[
    "fade",
    "fadeblack",
    "dissolve",
    "wipeleft",
    "wiperight",
    "slideleft",
    "slideright",
    "circleopen",
    "circleclose",
    "pixelize",
    "hblur",
];

pub(crate) fn sanitize_transition_type(raw: &str) -> &'static str {
    ALLOWED_TRANSITION_TYPES
        .iter()
        .find(|&&t| t == raw)
        .copied()
        .unwrap_or("fade")
}

/// 複数クリップを順番に合成する filter_complex 文字列と、出力全体の長さ(秒)を組み立てる。
///
/// 各クリップは独立した入力(`{i}:v`/`{i}:a`)として渡される想定で、以下の順で処理する:
/// 1. (任意)エフェクト適用(範囲ごとのぼかし/モザイク)
/// 2. トリム(`start`〜`end`)
/// 3. 共通解像度への正規化(アスペクト比維持のレターボックス)
/// 4. (任意)フェードイン/アウト
/// 5. 隣接クリップ同士を `xfade`/`acrossfade` で順番に合成
///
/// 音声を持たないクリップは、`silent_input_index` で指定した共有の無音入力
/// (`anullsrc`)から必要な長さだけ切り出して使う。
pub fn build_sequence_filter(
    clips: &[SequenceClipInput],
    target_width: u32,
    target_height: u32,
    target_fps: f64,
    silent_input_index: usize,
) -> Result<(String, f64), String> {
    if clips.is_empty() {
        return Err("シーケンスにクリップがありません".to_string());
    }
    if target_width == 0 || target_height == 0 {
        return Err("出力解像度が不正です".to_string());
    }
    if target_fps <= 0.0 {
        return Err("出力フレームレートが不正です".to_string());
    }

    let valid_clips: Vec<&SequenceClipInput> = clips.iter().filter(|c| c.end > c.start + 0.04).collect();
    if valid_clips.is_empty() {
        return Err("クリップの指定範囲が不正です(OUT点はIN点より後に設定してください)".to_string());
    }
    let clips = valid_clips;

    let mut steps: Vec<String> = Vec::new();
    let mut v_labels: Vec<String> = Vec::new();
    let mut a_labels: Vec<String> = Vec::new();
    let mut durations: Vec<f64> = Vec::new();

    for (i, clip) in clips.iter().enumerate() {
        let duration = (clip.end - clip.start).max(0.1);
        durations.push(duration);

        let video_source = if clip.effect_regions.is_empty() {
            format!("{i}:v")
        } else {
            let prefix = format!("c{i}_");
            let eff_label = format!("c{i}eff");
            let eff_filter =
                build_filter(&clip.effect_regions, &format!("{i}:v"), &prefix, &eff_label, 0.0, clip.fps)?;
            steps.push(eff_filter);
            eff_label
        };

        // scale/padで解像度を揃えても、フレームレート(=タイムベース)が違うクリップ同士は
        // xfadeが「timebaseが一致しない」とエラーになるため、fpsで明示的に揃える。
        let mut v_filters = vec![
            format!("trim=start={start}:end={end},setpts=PTS-STARTPTS", start = clip.start, end = clip.end),
            format!("scale={target_width}:{target_height}:force_original_aspect_ratio=decrease"),
            format!("pad={target_width}:{target_height}:(ow-iw)/2:(oh-ih)/2"),
            "setsar=1".to_string(),
            format!("fps={target_fps}"),
        ];

        if clip.fade_in > 0.0 {
            let fin = clip.fade_in.min(duration);
            v_filters.push(format!("fade=t=in:st=0:d={fin:.3}"));
        }
        if clip.fade_out > 0.0 {
            let fout = clip.fade_out.min(duration);
            let st = (duration - fout).max(0.0);
            v_filters.push(format!("fade=t=out:st={st:.3}:d={fout:.3}"));
        }

        let v_label = format!("v{i}");
        steps.push(format!("[{video_source}]{}[{v_label}]", v_filters.join(",")));
        v_labels.push(v_label);

        // サンプルレート/チャンネルレイアウトを 44100Hz/stereo に揃える。
        let mut a_filters = Vec::new();
        if clip.has_audio {
            a_filters.push(format!("atrim=start={start}:end={end},asetpts=PTS-STARTPTS", start = clip.start, end = clip.end));
            a_filters.push("aresample=44100".to_string());
            a_filters.push("aformat=channel_layouts=stereo".to_string());
        } else {
            a_filters.push(format!("atrim=duration={duration}"));
        }

        if clip.fade_in > 0.0 {
            let fin = clip.fade_in.min(duration);
            a_filters.push(format!("afade=t=in:st=0:d={fin:.3}"));
        }
        if clip.fade_out > 0.0 {
            let fout = clip.fade_out.min(duration);
            let st = (duration - fout).max(0.0);
            a_filters.push(format!("afade=t=out:st={st:.3}:d={fout:.3}"));
        }

        let a_label = format!("a{i}");
        let a_source = if clip.has_audio { format!("{i}:a") } else { format!("{silent_input_index}:a") };
        steps.push(format!("[{a_source}]{}[{a_label}]", a_filters.join(",")));
        a_labels.push(a_label);
    }

    let n = clips.len();
    let total_duration;

    if n == 1 {
        steps.push(format!("[{}]null[vout]", v_labels[0]));
        steps.push(format!("[{}]anull[aout]", a_labels[0]));
        total_duration = durations[0];
    } else {
        let mut cur_v = v_labels[0].clone();
        let mut cur_a = a_labels[0].clone();
        let mut cur_dur = durations[0];

        for k in 1..n {
            let requested = clips[k - 1].transition_duration.max(MIN_TRANSITION_SECONDS);
            let t = requested.min(cur_dur).min(durations[k]).max(0.01);
            let offset = (cur_dur - t).max(0.0);
            let transition_type = sanitize_transition_type(&clips[k - 1].transition_type);

            let is_last = k == n - 1;
            let out_v = if is_last { "vout".to_string() } else { format!("vx{k}") };
            let out_a = if is_last { "aout".to_string() } else { format!("ax{k}") };

            steps.push(format!(
                "[{cur_v}][{}]xfade=transition={transition_type}:duration={t}:offset={offset}[{out_v}]",
                v_labels[k]
            ));
            steps.push(format!("[{cur_a}][{}]acrossfade=d={t}[{out_a}]", a_labels[k]));

            cur_dur = cur_dur + durations[k] - t;
            cur_v = out_v;
            cur_a = out_a;
        }

        total_duration = cur_dur;
    }

    Ok((steps.join(";"), total_duration))
}

// NOTE: 元のTauri版にあった `export_sequence`(サブプロセスのffmpegに引数を渡して実行する
// 部分)はここでは移植しない。マイルストーン5でffmpeg-nextによるエンコードに置き換え、
// media.rsから`build_sequence_filter`を呼ぶ形にする。

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::RegionShape;

    fn clip(input: &str, start: f64, end: f64, has_audio: bool, transition_duration: f64) -> SequenceClipInput {
        SequenceClipInput {
            input: input.to_string(),
            start,
            end,
            has_audio,
            is_image: false,
            fps: 30.0,
            effect_regions: Vec::new(),
            transition_duration,
            transition_type: "fade".to_string(),
            fade_in: 0.0,
            fade_out: 0.0,
        }
    }

    #[test]
    fn applies_fade_in_and_fade_out_filters() {
        let mut c = clip("a.mp4", 0.0, 5.0, true, 0.5);
        c.fade_in = 1.0;
        c.fade_out = 1.5;
        let (filter, _total) = build_sequence_filter(&[c], 640, 360, 30.0, 1).unwrap();
        assert!(filter.contains("fade=t=in:st=0:d=1.000"));
        assert!(filter.contains("fade=t=out:st=3.500:d=1.500"));
        assert!(filter.contains("afade=t=in:st=0:d=1.000"));
        assert!(filter.contains("afade=t=out:st=3.500:d=1.500"));
    }

    #[test]
    fn rejects_empty_sequence() {
        assert!(build_sequence_filter(&[], 640, 360, 30.0, 1).is_err());
    }

    #[test]
    fn rejects_invalid_clip_range() {
        let clips = vec![clip("a.mp4", 3.0, 1.0, true, 0.5)];
        assert!(build_sequence_filter(&clips, 640, 360, 30.0, 1).is_err());
    }

    #[test]
    fn single_clip_uses_null_passthrough_and_full_duration() {
        let clips = vec![clip("a.mp4", 0.0, 5.0, true, 0.5)];
        let (filter, total) = build_sequence_filter(&clips, 640, 360, 30.0, 1).unwrap();
        assert!(filter.contains("[v0]null[vout]"));
        assert!(filter.contains("[a0]anull[aout]"));
        assert_eq!(total, 5.0);
    }

    #[test]
    fn two_clips_chain_via_xfade_with_correct_offset() {
        let clips = vec![clip("a.mp4", 0.0, 2.0, true, 0.5), clip("b.mp4", 0.0, 2.0, true, 0.5)];
        let (filter, total) = build_sequence_filter(&clips, 640, 360, 30.0, 2).unwrap();
        assert!(filter.contains("xfade=transition=fade:duration=0.5:offset=1.5[vout]"));
        assert!(filter.contains("acrossfade=d=0.5[aout]"));
        assert!((total - 3.5).abs() < 1e-9);
    }

    #[test]
    fn zero_transition_duration_is_clamped_to_minimum_not_negative_offset() {
        let clips = vec![clip("a.mp4", 0.0, 1.0, true, 0.0), clip("b.mp4", 0.0, 1.0, true, 0.0)];
        let (filter, _total) = build_sequence_filter(&clips, 640, 360, 30.0, 2).unwrap();
        assert!(filter.contains(&format!("duration={MIN_TRANSITION_SECONDS}")));
    }

    #[test]
    fn transition_duration_never_exceeds_either_adjacent_clip_length() {
        let clips = vec![clip("a.mp4", 0.0, 0.2, true, 10.0), clip("b.mp4", 0.0, 5.0, true, 10.0)];
        let (filter, _total) = build_sequence_filter(&clips, 640, 360, 30.0, 2).unwrap();
        assert!(filter.contains("duration=0.2:offset=0[vout]"));
    }

    #[test]
    fn silent_clip_uses_shared_anullsrc_input() {
        let clips = vec![clip("a.mp4", 0.0, 2.0, false, 0.5), clip("b.mp4", 0.0, 2.0, true, 0.5)];
        let (filter, _total) = build_sequence_filter(&clips, 640, 360, 30.0, 2).unwrap();
        assert!(filter.contains("[2:a]atrim=duration=2[a0]"));
        assert!(filter.contains("[1:a]atrim=start=0:end=2"));
    }

    #[test]
    fn per_clip_effect_is_applied_before_trim_and_scale() {
        let mut c = clip("a.mp4", 0.0, 2.0, true, 0.5);
        c.effect_regions = vec![EffectRegion {
            x: 0,
            y: 0,
            width: 50,
            height: 50,
            effect: "blur".to_string(),
            intensity: 10.0,
            shape: RegionShape::Rectangle,
            track: None,
            ..Default::default()
        }];
        let clips = vec![c, clip("b.mp4", 0.0, 2.0, true, 0.5)];
        let (filter, _total) = build_sequence_filter(&clips, 640, 360, 30.0, 2).unwrap();
        assert!(filter.contains("[0:v]split=2[c0_src0][c0_src1]"));
        assert!(filter.contains("[c0_src0]crop=50:50:0:0,gblur=sigma=20:steps=6"));
        assert!(filter.contains("[c0eff]trim=start=0:end=2"));
    }

    #[test]
    fn three_clips_chain_offsets_use_accumulated_duration() {
        let clips = vec![
            clip("a.mp4", 0.0, 2.0, true, 0.5),
            clip("b.mp4", 0.0, 2.0, true, 0.5),
            clip("c.mp4", 0.0, 2.0, true, 0.5),
        ];
        let (filter, total) = build_sequence_filter(&clips, 640, 360, 30.0, 3).unwrap();
        assert!(filter.contains("[v0][v1]xfade=transition=fade:duration=0.5:offset=1.5[vx1]"));
        assert!(filter.contains("[vx1][v2]xfade=transition=fade:duration=0.5:offset=3[vout]"));
        assert!((total - 5.0).abs() < 1e-9);
    }

    #[test]
    fn uses_requested_transition_type_when_allowed() {
        let mut a = clip("a.mp4", 0.0, 2.0, true, 0.5);
        a.transition_type = "wipeleft".to_string();
        let clips = vec![a, clip("b.mp4", 0.0, 2.0, true, 0.5)];
        let (filter, _total) = build_sequence_filter(&clips, 640, 360, 30.0, 2).unwrap();
        assert!(filter.contains("xfade=transition=wipeleft:duration=0.5:offset=1.5[vout]"));
    }

    #[test]
    fn falls_back_to_fade_for_unknown_transition_type() {
        let mut a = clip("a.mp4", 0.0, 2.0, true, 0.5);
        a.transition_type = "'; rm -rf /".to_string();
        let clips = vec![a, clip("b.mp4", 0.0, 2.0, true, 0.5)];
        let (filter, _total) = build_sequence_filter(&clips, 640, 360, 30.0, 2).unwrap();
        assert!(filter.contains("xfade=transition=fade:duration=0.5:offset=1.5[vout]"));
    }
}
