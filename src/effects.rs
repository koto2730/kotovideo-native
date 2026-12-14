use serde::{Deserialize, Serialize};

/// エフェクト範囲の形状。多角形は現状未対応。
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RegionShape {
    #[default]
    Rectangle,
    Ellipse,
}

/// 自動追跡(`tracking::track_region`)が出力する1点。`t` は追跡元クリップの
/// (トリム前の)絶対時刻(秒)で記録する。`x`/`y` は範囲の左上座標、`width`/`height` は
/// そのフレームでの範囲のサイズ(拡大・縮小する被写体に追従した結果)。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TrackKeyframe {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EffectRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// この範囲に適用するエフェクト("blur"/"mosaic")。範囲ごとに独立して持つ
    /// (以前は書き出しコマンド単位で1つしか持てず、モザイク範囲を追加すると既存の
    /// ぼかし範囲まで巻き込まれてモザイクになってしまうバグがあったため、範囲自身に
    /// 持たせるよう変更した)。
    #[serde(default)]
    pub effect: String,
    #[serde(default)]
    pub intensity: f64,
    #[serde(default)]
    pub shape: RegionShape,
    /// 自動追跡結果。`Some`(かつ2点以上)のときは `x`/`y` の代わりに、時刻に応じて
    /// 区分線形補間した位置で crop/overlay する。
    #[serde(default)]
    pub track: Option<Vec<TrackKeyframe>>,
    /// 追跡していない(固定)範囲にのみ使う、効果を有効にする区間(絶対時刻、秒)。
    /// `track`を持つ範囲では無視する(追跡データ自体が区間を持つため)。
    #[serde(default)]
    pub start_time: Option<f64>,
    #[serde(default)]
    pub end_time: Option<f64>,
}

fn effect_filter_step(effect: &str, intensity: f64, width: u32, height: u32) -> Result<String, String> {
    match effect {
        "blur" => {
            let sigma = (intensity * 2.0).max(0.1);
            // gblurは内部的に反復回数(steps)が少ないと、高sigmaでも細かい文字等の
            // コントラストが完全には消えずに残ることを実測で確認した(steps既定値1では
            // sigma=75でも明暗差が残る、steps=6にすると同じsigmaでほぼ完全に均一化される)。
            // 最大品質のため常に最大値(6)を使う。
            Ok(format!("gblur=sigma={sigma}:steps=6"))
        }
        "mosaic" => {
            // intensity をブロックサイズ(元映像のピクセル数)として直接扱う。
            // 範囲のサイズに関わらず、強度を上げるほどブロックが大きくなる。
            let block = intensity.max(1.0);
            let down_w = ((width as f64 / block).floor() as u32).max(1);
            let down_h = ((height as f64 / block).floor() as u32).max(1);
            // 縮小(ぼかし相当)は area(平均化)、拡大(ブロック感を出す)は neighbor(最近傍)。
            // 縮小側もneighborだと単なる間引きサンプリングになり、細かい文字等の模様が
            // 平均化されずにほぼそのまま残ってしまう(縞模様での実測で確認済み: neighbor
            // 縮小だとコントラストがほぼ無傷で残るが、area縮小だとほぼ完全に均一化される)。
            Ok(format!(
                "scale={down_w}:{down_h}:flags=area,scale={width}:{height}:flags=neighbor"
            ))
        }
        other => Err(format!("不明なエフェクトです: {other}")),
    }
}

/// 楕円形に切り抜くための静的なマスクフィルタ断片(追跡なし、またはサイズ不変の範囲用)。
/// `geq` の組み込み変数 `X`/`Y`/`W`/`H` は(crop済みの)このストリーム自身のピクセル座標・
/// サイズを指すため、範囲のサイズをRust側から渡す必要はない。`lum='p(X,Y)'` で元の輝度を
/// そのまま保持しつつ、楕円の内側だけ `a=255`(不透明)・外側は `a=0`(透明)にする。
const ELLIPSE_MASK: &str =
    "format=yuva420p,geq=lum='p(X,Y)':a='if(lte(pow((X-W/2)/(W/2),2)+pow((Y-H/2)/(H/2),2),1),255,0)'";

/// `keyframes`(`track::TrackKeyframe`、絶対時刻順とは限らないので内部でソートする)から、
/// 区分線形補間の式を組み立てる。`t_expr`は式中で使う時間変数の文字列表現
/// (`crop`/`overlay`の`x`/`y`用途では`"t"`系、`geq`用途では`t`が使えないため`"N/fps"`系。
/// [pts_time_expr]/[frame_number_time_expr]参照)。keyframeが1点だけの場合は定数式になる。
fn track_expr(keyframes: &[TrackKeyframe], pick: impl Fn(&TrackKeyframe) -> f64, t_expr: &str) -> String {
    let mut sorted: Vec<&TrackKeyframe> = keyframes.iter().collect();
    sorted.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap());

    let last = *sorted.last().expect("track_expr は空でないkeyframesを前提とする");
    let mut acc = format!("{:.6}", pick(last));

    for pair in sorted.windows(2).rev() {
        let (k0, k1) = (pair[0], pair[1]);
        let (v0, v1, t0, t1) = (pick(k0), pick(k1), k0.t, k1.t);
        let lerp = format!("({v0:.6}+({v1:.6}-({v0:.6}))*(({t_expr})-({t0:.6}))/({t1:.6}-({t0:.6})))");
        acc = format!("if(lt({t_expr},{t1:.6}),{lerp},{acc})");
    }

    let first = sorted[0];
    format!("if(lt({t_expr},{:.6}),{:.6},{acc})", first.t, pick(first))
}

/// `crop`/`overlay`の`x`/`y`で使う時間変数。この2つのフィルタは`t`(秒、pts由来)を
/// サポートしており、フィルタチェーン内で評価される`t`に`time_offset`を足すと
/// keyframeの絶対時刻と揃う。
pub(crate) fn pts_time_expr(time_offset: f64) -> String {
    if time_offset == 0.0 { "t".to_string() } else { format!("(t+{time_offset:.6})") }
}

/// `geq`(サイズ追跡のアルファマスクで使用)で使う時間変数。`geq`は`t`をサポートして
/// いない(`N`=フレーム番号のみ対応、実測で確認済み)ため、`N/fps`で秒相当の値を作る。
fn frame_number_time_expr(time_offset: f64, fps: f64) -> String {
    if time_offset == 0.0 {
        format!("(N/{fps:.6})")
    } else {
        format!("(N/{fps:.6}+{time_offset:.6})")
    }
}

/// サイズ追跡用の矩形アルファマスク。`{max_w}×{max_h}`(固定サイズの crop窓)の中心に、
/// その時刻の実際の範囲サイズ(`w_expr`×`h_expr`、`N`ベースの式)ぶんだけ矩形に
/// 不透明(255)、それ以外は透明(0)にする。
fn dynamic_rect_mask(max_w: u32, max_h: u32, w_expr: &str, h_expr: &str) -> String {
    format!(
        "format=yuva420p,geq=lum='p(X,Y)':a='if(lte(abs(X-{max_w}/2),({w_expr})/2),if(lte(abs(Y-{max_h}/2),({h_expr})/2),255,0),0)'"
    )
}

/// サイズ追跡用の楕円アルファマスク。[ELLIPSE_MASK]と同じ判定式だが、半径(`W/2`/`H/2`)を
/// 固定の crop窓サイズではなく、その時刻の実際の範囲サイズの半分(`N`ベースの式)にする。
fn dynamic_ellipse_mask(max_w: u32, max_h: u32, w_expr: &str, h_expr: &str) -> String {
    format!(
        "format=yuva420p,geq=lum='p(X,Y)':a='if(lte(pow((X-{max_w}/2)/(({w_expr})/2),2)+pow((Y-{max_h}/2)/(({h_expr})/2),2),1),255,0)'"
    )
}

/// `regions` の各範囲だけにぼかし・モザイクを掛けて元映像に順番に重ね直す filter_complex の
/// 断片を組み立てる。各範囲は元映像から独立してクロップ・加工してから合成するため、
/// 範囲同士が重なっていても二重に加工されない。
///
/// - `source_label`: 入力ストリームのラベル(例: `"0:v"`、複数クリップ合成時は `"2:v"` 等)
/// - `label_prefix`: 内部で使う中間ラベル(`fg0`/`tmp0`等)の衝突を避けるための接頭辞。
///   1つの filter_complex 内で複数回呼び出す場合(複数クリップの合成等)は呼び出しごとに
///   ユニークな値を指定すること
/// - `out_label`: 最終出力に付けるラベル名(例: `"out"`)。呼び出し側は `-map "[out_label]"`
///   や後続フィルタから `[out_label]` として参照する
/// - `time_offset`: このフィルタチェーンで評価される `t`/`N` の基点を、範囲の`track`に
///   記録された絶対時刻と揃えるための補正値([pts_time_expr]/[frame_number_time_expr]参照)。
///   `track`を持つ範囲が無ければ未使用
/// - `source_fps`: `track`を持つ範囲のサイズ追跡マスクで`N`を秒に変換するために使う、
///   このフィルタチェーンに入力されるストリームの実際のfps。`track`を持つ範囲が無ければ未使用
///
/// # サイズが変わる範囲の実装について
/// ffmpegの`crop`フィルタは`x`/`y`(位置)は`t`を使った式で毎フレーム変えられるが、
/// `w`/`h`(出力サイズ)は式中で`t`を使えず、フィルタグラフ内でストリームのフレームサイズを
/// 動画の途中で変えることは基本的にできない。そのため、サイズを追跡している範囲は
/// 「被写体が取りうる最大サイズ」で`crop`自体は固定し、その中で`geq`によるアルファマスク
/// ([dynamic_rect_mask]/[dynamic_ellipse_mask])を使って「その時刻の実際のサイズ」の部分だけを
/// 不透明にする。
pub fn build_filter(
    regions: &[EffectRegion],
    source_label: &str,
    label_prefix: &str,
    out_label: &str,
    time_offset: f64,
    source_fps: f64,
) -> Result<String, String> {
    if regions.is_empty() {
        return Err("範囲が指定されていません".to_string());
    }
    for region in regions {
        if region.width == 0 || region.height == 0 {
            return Err("範囲の幅・高さは0より大きい必要があります".to_string());
        }
    }

    let mut steps = Vec::new();
    let mut fg_labels = Vec::new();

    // `source_label` はこの後、各範囲のcrop元として(regions.len()回)、かつ最初のoverlayの
    // ベースとして(1回)、合計 regions.len()+1 回参照される。ffmpeg CLIの-filter_complexは
    // 同じ入力ラベルの複数参照を暗黙にsplitしてくれるが、ffmpeg-next(Graph::parse)が直接
    // 呼ぶlibavfilterの生パーサーにはその機能が無く、明示的にsplitしないと
    // "not connected to any source" エラーになる(実機で確認済み)。ffmpeg CLI側から見ても
    // 明示的なsplitは無害なので、両方の実行方式で共有するこの関数に組み込んでおく。
    let branch_count = regions.len() + 1;
    let split_labels: Vec<String> = (0..branch_count).map(|i| format!("{label_prefix}src{i}")).collect();
    steps.push(format!(
        "[{source_label}]split={branch_count}{}",
        split_labels.iter().map(|l| format!("[{l}]")).collect::<String>()
    ));

    for (i, region) in regions.iter().enumerate() {
        let shape = region.shape;
        let track = region.track.as_deref().filter(|kfs| kfs.len() >= 2);
        // 追跡範囲は最初/最後のキーフレーム時刻の外側では位置(・サイズ)が端点で固定されて
        // しまうため、その区間の外では合成自体を無効化し(enable)、元映像をそのまま透過させる。
        let (crop_w, crop_h, win_x, win_y, enable, size_mask) = match track {
            Some(kfs) => {
                let mut sorted: Vec<&TrackKeyframe> = kfs.iter().collect();
                sorted.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap());
                let first_t = sorted[0].t;
                let last_t = sorted[sorted.len() - 1].t;
                let t_pts = pts_time_expr(time_offset);
                let enable = format!(":enable='between({t_pts},{first_t:.6},{last_t:.6})'");

                let max_w = kfs.iter().fold(0.0_f64, |m, k| m.max(k.width)).ceil().max(1.0) as u32;
                let max_h = kfs.iter().fold(0.0_f64, |m, k| m.max(k.height)).ceil().max(1.0) as u32;

                let x_inner = track_expr(kfs, |k| k.x, &t_pts);
                let y_inner = track_expr(kfs, |k| k.y, &t_pts);
                let w_inner_pts = track_expr(kfs, |k| k.width, &t_pts);
                let h_inner_pts = track_expr(kfs, |k| k.height, &t_pts);
                let win_x = format!("x='(({x_inner})+(({w_inner_pts})/2)-({max_w}/2))'");
                let win_y = format!("y='(({y_inner})+(({h_inner_pts})/2)-({max_h}/2))'");

                let t_frame = frame_number_time_expr(time_offset, source_fps);
                let w_inner_n = track_expr(kfs, |k| k.width, &t_frame);
                let h_inner_n = track_expr(kfs, |k| k.height, &t_frame);

                (max_w.to_string(), max_h.to_string(), win_x, win_y, enable, Some((max_w, max_h, w_inner_n, h_inner_n)))
            }
            None => {
                let enable = match (region.start_time, region.end_time) {
                    (Some(s), Some(e)) => {
                        format!(":enable='between({},{s:.6},{e:.6})'", pts_time_expr(time_offset))
                    }
                    (Some(s), None) => format!(":enable='gte({},{s:.6})'", pts_time_expr(time_offset)),
                    (None, Some(e)) => format!(":enable='lte({},{e:.6})'", pts_time_expr(time_offset)),
                    (None, None) => String::new(),
                };
                (region.width.to_string(), region.height.to_string(), region.x.to_string(), region.y.to_string(), enable, None)
            }
        };

        let effect_width = size_mask.as_ref().map(|(w, ..)| *w).unwrap_or(region.width);
        let effect_height = size_mask.as_ref().map(|(_, h, ..)| *h).unwrap_or(region.height);
        let effect_filter = effect_filter_step(&region.effect, region.intensity, effect_width, effect_height)?;
        let fg = format!("{label_prefix}fg{i}");

        let mask = match (shape, &size_mask) {
            (RegionShape::Rectangle, None) => String::new(),
            (RegionShape::Rectangle, Some((max_w, max_h, w_n, h_n))) => {
                format!(",{}", dynamic_rect_mask(*max_w, *max_h, w_n, h_n))
            }
            (RegionShape::Ellipse, None) => format!(",{ELLIPSE_MASK}"),
            (RegionShape::Ellipse, Some((max_w, max_h, w_n, h_n))) => {
                format!(",{}", dynamic_ellipse_mask(*max_w, *max_h, w_n, h_n))
            }
        };
        steps.push(format!(
            "[{}]crop={crop_w}:{crop_h}:{win_x}:{win_y},{effect_filter}{mask}[{fg}]",
            split_labels[i]
        ));
        fg_labels.push((fg, win_x, win_y, enable));
    }

    let mut current = split_labels[regions.len()].clone();
    let last = fg_labels.len() - 1;
    for (i, (fg, x_expr, y_expr, enable)) in fg_labels.into_iter().enumerate() {
        let step_out = if i == last { out_label.to_string() } else { format!("{label_prefix}tmp{i}") };
        steps.push(format!("[{current}][{fg}]overlay={x_expr}:{y_expr}{enable}[{step_out}]"));
        current = step_out;
    }

    Ok(steps.join(";"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region() -> EffectRegion {
        EffectRegion {
            x: 10,
            y: 20,
            width: 100,
            height: 80,
            effect: "blur".to_string(),
            intensity: 10.0,
            shape: RegionShape::Rectangle,
            track: None,
            ..Default::default()
        }
    }

    fn mosaic_region() -> EffectRegion {
        EffectRegion { effect: "mosaic".to_string(), ..region() }
    }

    fn ellipse_region() -> EffectRegion {
        EffectRegion { shape: RegionShape::Ellipse, ..region() }
    }

    #[test]
    fn builds_blur_filter_with_crop_and_overlay() {
        let filter = build_filter(&[region()], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(filter.contains("crop=100:80:10:20"));
        assert!(filter.contains("gblur=sigma=20:steps=6"));
        assert!(filter.contains("overlay=10:20[out]"));
    }

    #[test]
    fn builds_mosaic_filter_with_pixel_sized_blocks() {
        let filter = build_filter(&[mosaic_region()], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(filter.contains("crop=100:80:10:20"));
        assert!(filter.contains("scale=10:8:flags=area"));
        assert!(filter.contains("overlay=10:20[out]"));
    }

    #[test]
    fn mosaic_block_size_is_independent_of_region_size() {
        let big = EffectRegion { width: 1000, height: 800, ..mosaic_region() };
        let filter = build_filter(&[big], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(filter.contains("scale=100:80:flags=area"));
    }

    #[test]
    fn mosaic_intensity_never_produces_zero_sized_scale() {
        let huge_block = EffectRegion { intensity: 10_000.0, ..mosaic_region() };
        let filter = build_filter(&[huge_block], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(filter.contains("scale=1:1:flags=area"));
    }

    #[test]
    fn rejects_unknown_effect() {
        let unknown = EffectRegion { effect: "sparkle".to_string(), ..region() };
        assert!(build_filter(&[unknown], "0:v", "", "out", 0.0, 30.0).is_err());
    }

    #[test]
    fn rejects_empty_region() {
        let empty = EffectRegion { width: 0, ..region() };
        assert!(build_filter(&[empty], "0:v", "", "out", 0.0, 30.0).is_err());
    }

    #[test]
    fn rejects_no_regions() {
        assert!(build_filter(&[], "0:v", "", "out", 0.0, 30.0).is_err());
    }

    #[test]
    fn chains_multiple_regions_each_from_original_source() {
        let a = EffectRegion { x: 0, y: 0, width: 50, height: 50, ..region() };
        let b = EffectRegion { x: 100, y: 100, width: 60, height: 40, ..region() };
        let filter = build_filter(&[a, b], "0:v", "", "out", 0.0, 30.0).unwrap();

        // "0:v"は2範囲+overlayベース分の3箇所から参照されるため、明示的にsplitされる
        // (ffmpeg-nextの生libavfilterパーサーは同一入力ラベルの複数参照を自動splitしないため)。
        assert!(filter.contains("[0:v]split=3[src0][src1][src2]"));
        assert!(filter.contains("[src0]crop=50:50:0:0"));
        assert!(filter.contains("[src1]crop=60:40:100:100"));
        assert!(filter.contains("[src2][fg0]overlay=0:0[tmp0]"));
        assert!(filter.contains("[tmp0][fg1]overlay=100:100[out]"));
    }

    #[test]
    fn regions_can_each_use_a_different_effect() {
        let blurred = EffectRegion { x: 0, y: 0, width: 50, height: 50, ..region() };
        let mosaiced = EffectRegion { x: 100, y: 100, width: 60, height: 40, ..mosaic_region() };
        let filter = build_filter(&[blurred, mosaiced], "0:v", "", "out", 0.0, 30.0).unwrap();
        // 先頭segmentはsplit、以降がfg0/fg1のcropステップ。
        let fg0_part = filter.split(';').nth(1).unwrap();
        assert!(fg0_part.contains("gblur="));
        assert!(!fg0_part.contains("scale="));
        let fg1_part = filter.split(';').nth(2).unwrap();
        assert!(fg1_part.contains("scale="));
        assert!(!fg1_part.contains("gblur="));
    }

    #[test]
    fn supports_label_prefix_for_multi_clip_composition() {
        let a = EffectRegion { x: 0, y: 0, width: 50, height: 50, ..region() };
        let filter = build_filter(&[a], "2:v", "c2_", "clip2eff", 0.0, 30.0).unwrap();
        assert!(filter.contains("[2:v]split=2[c2_src0][c2_src1]"));
        assert!(filter.contains("[c2_src0]crop=50:50:0:0"));
        assert!(filter.contains("[c2_fg0]"));
        assert!(filter.contains("[clip2eff]"));
        assert!(!filter.contains("[0:v]"));
    }

    #[test]
    fn ellipse_shape_applies_geq_alpha_mask_after_crop_and_effect() {
        let filter = build_filter(&[ellipse_region()], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(filter.contains("crop=100:80:10:20,gblur=sigma=20:steps=6,format=yuva420p,geq="));
        assert!(filter.contains("overlay=10:20[out]"));
    }

    #[test]
    fn rectangle_shape_has_no_alpha_mask() {
        let filter = build_filter(&[region()], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(!filter.contains("geq="));
        assert!(!filter.contains("yuva420p"));
    }

    #[test]
    fn mixed_shapes_in_one_call_each_get_correct_treatment() {
        let filter = build_filter(&[region(), ellipse_region()], "0:v", "", "out", 0.0, 30.0).unwrap();
        // 先頭segmentはsplit、以降がfg0/fg1のcropステップ。
        let fg0_part = filter.split(';').nth(1).unwrap();
        assert!(!fg0_part.contains("geq="));
        let fg1_part = filter.split(';').nth(2).unwrap();
        assert!(fg1_part.contains("geq="));
    }

    fn tracked_region() -> EffectRegion {
        EffectRegion {
            track: Some(vec![
                TrackKeyframe { t: 0.0, x: 10.0, y: 20.0, width: 100.0, height: 80.0 },
                TrackKeyframe { t: 1.0, x: 30.0, y: 20.0, width: 120.0, height: 96.0 },
                TrackKeyframe { t: 2.0, x: 50.0, y: 60.0, width: 140.0, height: 112.0 },
            ]),
            ..region()
        }
    }

    #[test]
    fn tracked_region_uses_fixed_max_crop_with_dynamic_position_and_size_mask() {
        let filter = build_filter(&[tracked_region()], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(filter.contains("crop=140:112:x='"));
        assert!(filter.contains("overlay=x='"));
        assert!(filter.contains("30.000000"));
        assert!(filter.contains("50.000000"));
        assert!(filter.contains("60.000000"));
        assert!(filter.contains("geq="));
        assert!(filter.contains("yuva420p"));
        assert!(filter.contains("N/30.000000"));
        assert!(filter.contains("120.000000"));
    }

    #[test]
    fn tracked_region_overlay_is_time_gated_to_the_tracked_range() {
        let filter = build_filter(&[tracked_region()], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(filter.contains(":enable='between(t,0.000000,2.000000)'"));
        // 先頭segmentはsplit、次がcropステップ。
        let crop_part = filter.split(';').nth(1).unwrap();
        assert!(!crop_part.contains("enable="));
    }

    #[test]
    fn untracked_region_overlay_has_no_enable_gate() {
        let filter = build_filter(&[region()], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(!filter.contains("enable="));
    }

    #[test]
    fn untracked_region_with_explicit_bounds_is_time_gated() {
        let mut r = region();
        r.start_time = Some(1.5);
        r.end_time = Some(4.5);
        let filter = build_filter(&[r], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(filter.contains(":enable='between(t,1.500000,4.500000)'"));
        assert!(filter.contains("crop=100:80:10:20"));
    }

    #[test]
    fn untracked_region_with_only_start_time_stays_enabled_until_the_end() {
        let mut r = region();
        r.start_time = Some(2.0);
        let filter = build_filter(&[r], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(filter.contains(":enable='gte(t,2.000000)'"));
    }

    #[test]
    fn untracked_region_with_only_end_time_is_enabled_from_the_start() {
        let mut r = region();
        r.end_time = Some(3.0);
        let filter = build_filter(&[r], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(filter.contains(":enable='lte(t,3.000000)'"));
    }

    #[test]
    fn single_point_track_is_treated_as_static_position() {
        let mut r = region();
        r.track = Some(vec![TrackKeyframe { t: 5.0, x: 99.0, y: 88.0, width: 100.0, height: 80.0 }]);
        let filter = build_filter(&[r], "0:v", "", "out", 0.0, 30.0).unwrap();
        assert!(filter.contains("crop=100:80:10:20"));
    }

    #[test]
    fn track_expr_returns_endpoint_values_outside_the_recorded_range() {
        let kfs = vec![
            TrackKeyframe { t: 1.0, x: 100.0, y: 0.0, width: 50.0, height: 50.0 },
            TrackKeyframe { t: 2.0, x: 200.0, y: 0.0, width: 50.0, height: 50.0 },
        ];
        let expr = track_expr(&kfs, |k| k.x, &pts_time_expr(0.0));
        assert!(expr.contains("100.000000"));
        assert!(expr.contains("200.000000"));
        assert!(expr.starts_with("if(lt(t,1.000000),100.000000,"));
    }

    #[test]
    fn track_expr_applies_time_offset_for_absolute_alignment() {
        let kfs = vec![
            TrackKeyframe { t: 0.0, x: 0.0, y: 0.0, width: 50.0, height: 50.0 },
            TrackKeyframe { t: 1.0, x: 10.0, y: 0.0, width: 50.0, height: 50.0 },
        ];
        let expr = track_expr(&kfs, |k| k.x, &pts_time_expr(2.5));
        assert!(expr.contains("(t+2.500000)"));
    }
}
