use crate::effects::TrackKeyframe;

/// テンプレート位置を探索する範囲(前フレームの中心を基準に、片側あたりのピクセル数)の既定値。
/// 値が大きいほど1フレームあたりの速い動きに追従できるが、探索コストは概ね
/// 半径の2乗で増える。呼び出し側が`search_radius`で上書きできる。
pub(crate) const DEFAULT_SEARCH_RADIUS: i64 = 24;
/// `search_radius`に許容する範囲。小さすぎると全く動かせず、大きすぎると探索コストが
/// 過大になる(かつ類似パターンへの誤マッチも増える)ため両端をクランプする。
pub(crate) const MIN_SEARCH_RADIUS: i64 = 4;
pub(crate) const MAX_SEARCH_RADIUS: i64 = 150;
/// 1フレームで試す拡大・縮小率。前フレームのサイズに対する比率で、範囲は前フレームの
/// サイズを基準に毎フレーム再計算するため、何フレームも掛けて連続的にズームする被写体にも
/// 追従できる(1フレームあたりの変化はこの中の最大±10%までだが積み重なる)。
/// 大きい順に並べているのは、単色に近い被写体では複数サイズが同スコア(タイ)になりやすく、
/// タイの場合は先に試した方を採用するため(小さい方を優先すると、被写体が実際は拡大している
/// のにいつまでも小さいサイズに留まり続けてしまう)。
const SCALE_STEPS: &[f64] = &[1.10, 1.05, 1.0, 0.95, 0.90];
/// テンプレートが縮み過ぎて実質追跡不能になるのを防ぐ下限(px)。
const MIN_BOX_SIZE: i64 = 4;
/// 追跡開始時のサイズに対して許容する拡大・縮小率の範囲。単色に近い/自己相似的な背景
/// (例: フラクタル模様)では、どんなサイズのテンプレートでも同じくらい良く一致してしまい、
/// [SCALE_STEPS]のタイブレーク(大きい方を優先)と相まってサイズがフレーム全体まで
/// 際限なく暴走することを実測で確認した。この範囲でクランプして暴走を防ぐ。
const MIN_SIZE_RATIO: f64 = 0.60;
const MAX_SIZE_RATIO: f64 = 4.0;
/// この平均絶対差分(0〜255、[best_match]のスコア)を超える一致度の低いフレームが
/// [LOST_CONSECUTIVE_FRAMES]連続したら、対象を見失った(画面外に出た/隠れた等)と判断して
/// そこで追跡を打ち切る。1フレームだけの一時的な誤差(モーションブラー等)で誤って
/// 打ち切らないよう、複数フレーム連続することを条件にしている。
const LOST_SCORE_THRESHOLD: f64 = 60.0;
const LOST_CONSECUTIVE_FRAMES: usize = 5;
/// filter_complex に埋め込む式が肥大化しないよう、追跡結果はこの件数まで間引く。
/// `crop`/`overlay`の`x`/`y`式は90点でも問題なかったが、サイズ追跡時の`geq`アルファマスク式
/// (`effects.rs`)は内部でこれの2倍近く長い式になり、実測で90点だとffmpegの`geq`フィルタが
/// `Error initializing filters`で起動に失敗することを確認した(80点は成功)。安全マージンを
/// 見て60点までに間引く。
pub(crate) const MAX_KEYFRAMES: usize = 60;
/// 1回の追跡で処理するフレーム数の上限(計算時間の暴走を防ぐ安全弁)。
pub(crate) const MAX_FRAMES: usize = 1800;

/// 追跡した範囲の1フレーム分。`x`/`y`は左上座標。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TrackedBox {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

/// 最近傍法によるグレースケール画像のリサイズ。拡大・縮小率を変えたテンプレートを
/// 都度作り直して照合するために使う(外部クレート非依存)。
fn resize_nearest(src: &[u8], src_w: i64, src_h: i64, dst_w: i64, dst_h: i64) -> Vec<u8> {
    let mut out = vec![0u8; (dst_w * dst_h) as usize];
    for dy in 0..dst_h {
        let sy = (dy * src_h / dst_h).min(src_h - 1);
        for dx in 0..dst_w {
            let sx = (dx * src_w / dst_w).min(src_w - 1);
            out[(dy * dst_w + dx) as usize] = src[(sy * src_w + sx) as usize];
        }
    }
    out
}

/// テンプレートの1辺がこのピクセル数を超えたら、SAD計算で間引いてサンプリングする
/// (`stride`)。範囲が大きいほど探索1回あたりのコストが線形以上に増えて実用的な速度で
/// 動かなくなるため、大きな範囲では縦横ともに間引いて比較ピクセル数を絞る。
/// 小さい範囲は影響が出ないよう間引かない。
const SAD_SAMPLE_TARGET: i64 = 48;

fn sad_stride(size: i64) -> i64 {
    (size / SAD_SAMPLE_TARGET).max(1)
}

fn best_match(
    frame: &[u8],
    frame_w: i64,
    frame_h: i64,
    template: &[u8],
    tw: i64,
    th: i64,
    search_cx: i64,
    search_cy: i64,
    search_radius: i64,
) -> (i64, i64, f64) {
    let max_allowed_x = (frame_w - tw).max(0);
    let max_allowed_y = (frame_h - th).max(0);

    let desired_x = (search_cx - tw / 2).clamp(0, max_allowed_x);
    let desired_y = (search_cy - th / 2).clamp(0, max_allowed_y);

    let min_x = (desired_x - search_radius).clamp(0, max_allowed_x);
    let max_x = (desired_x + search_radius).clamp(0, max_allowed_x);
    let min_y = (desired_y - search_radius).clamp(0, max_allowed_y);
    let max_y = (desired_y + search_radius).clamp(0, max_allowed_y);

    let mut best_x = desired_x;
    let mut best_y = desired_y;
    let mut best_score = f64::MAX;

    let row_stride = sad_stride(th);
    let col_stride = sad_stride(tw);
    let sampled_rows = (0..th).step_by(row_stride as usize).count();
    let sampled_cols = (0..tw).step_by(col_stride as usize).count();
    let pixel_count = (sampled_rows * sampled_cols) as f64;

    for cy in min_y..=max_y {
        for cx in min_x..=max_x {
            let mut score: i64 = 0;
            let cutoff = (best_score * pixel_count) as i64;
            'rows: for row in (0..th).step_by(row_stride as usize) {
                let fy = (cy + row).min(frame_h - 1) as usize;
                let frame_row_offset = fy * frame_w as usize;
                let tmpl_row_start = (row * tw) as usize;
                for col in (0..tw).step_by(col_stride as usize) {
                    let fx = (cx + col).min(frame_w - 1) as usize;
                    let f = frame[frame_row_offset + fx] as i64;
                    let t = template[tmpl_row_start + col as usize] as i64;
                    score += (f - t).abs();
                    if score >= cutoff {
                        break 'rows;
                    }
                }
            }
            let mean = score as f64 / pixel_count;
            if mean < best_score {
                best_score = mean;
                best_x = cx;
                best_y = cy;
            }
        }
    }

    (best_x, best_y, best_score)
}

/// グレースケール(1バイト/px)の連続フレーム列に対してブロックマッチング追跡を行う。
/// 最初のフレームの `(x0,y0,w,h)` をテンプレートとして保持し(以後リサイズして使い回す)、
/// 以降のフレームでは前フレームの中心付近・複数の拡大縮小率(`SCALE_STEPS`)を試して
/// 最もよく一致する位置とサイズを選ぶ。戻り値はフレームごとの範囲。
pub(crate) fn track_frames(
    frames: impl Iterator<Item = Vec<u8>>,
    frame_w: i64,
    frame_h: i64,
    x0: i64,
    y0: i64,
    w0: i64,
    h0: i64,
    search_radius: i64,
) -> Vec<TrackedBox> {
    let mut boxes = Vec::new();
    let mut template: Option<(Vec<u8>, i64, i64)> = None;
    let mut prev_cx = x0 + w0 / 2;
    let mut prev_cy = y0 + h0 / 2;
    let mut prev_w = w0;
    let mut prev_h = h0;
    let mut consecutive_bad = 0usize;

    for frame in frames {
        match &template {
            None => {
                let mut t = vec![0u8; (w0 * h0) as usize];
                for row in 0..h0 {
                    let src_start = ((y0 + row) * frame_w + x0) as usize;
                    let dst_start = (row * w0) as usize;
                    t[dst_start..dst_start + w0 as usize]
                        .copy_from_slice(&frame[src_start..src_start + w0 as usize]);
                }
                template = Some((t, w0, h0));
                boxes.push(TrackedBox { x: x0, y: y0, w: w0, h: h0 });
            }
            Some((orig, orig_w, orig_h)) => {
                let min_w = MIN_BOX_SIZE.max((w0 as f64 * MIN_SIZE_RATIO).round() as i64);
                let max_w_allowed = frame_w.min((w0 as f64 * MAX_SIZE_RATIO).round() as i64);
                let min_h = MIN_BOX_SIZE.max((h0 as f64 * MIN_SIZE_RATIO).round() as i64);
                let max_h_allowed = frame_h.min((h0 as f64 * MAX_SIZE_RATIO).round() as i64);

                let mut best: Option<(TrackedBox, f64)> = None;
                for &scale in SCALE_STEPS {
                    let cw = ((prev_w as f64) * scale).round() as i64;
                    let ch = ((prev_h as f64) * scale).round() as i64;
                    let cw = cw.clamp(min_w, max_w_allowed);
                    let ch = ch.clamp(min_h, max_h_allowed);
                    let resized = resize_nearest(orig, *orig_w, *orig_h, cw, ch);
                    let (x, y, mut score) =
                        best_match(&frame, frame_w, frame_h, &resized, cw, ch, prev_cx, prev_cy, search_radius);
                    if scale < 1.0 {
                        score *= 1.08;
                    }
                    if best.as_ref().map(|(_, s)| score < *s).unwrap_or(true) {
                        best = Some((TrackedBox { x, y, w: cw, h: ch }, score));
                    }
                }
                let (winner, winner_score) = best.expect("SCALE_STEPS is non-empty");
                prev_cx = winner.x + winner.w / 2;
                prev_cy = winner.y + winner.h / 2;
                prev_w = winner.w;
                prev_h = winner.h;
                boxes.push(winner);

                if winner_score > LOST_SCORE_THRESHOLD {
                    consecutive_bad += 1;
                    if consecutive_bad >= LOST_CONSECUTIVE_FRAMES {
                        // 対象を見失ったとみなし、一致しなくなり始めた直前までで打ち切る
                        // (誤マッチが連続した末尾フレーム群は破棄する)。
                        boxes.truncate(boxes.len() - consecutive_bad);
                        break;
                    }
                } else {
                    consecutive_bad = 0;
                }
            }
        }
    }

    // 追跡の最終フレーム群で過剰な縮小が発生している場合は、直前までの安定したサイズ・アスペクトで補正する
    if boxes.len() >= 2 {
        let last_idx = boxes.len() - 1;
        let prev = boxes[last_idx - 1];
        let curr = &mut boxes[last_idx];
        if curr.w < (prev.w as f64 * 0.85) as i64 || curr.h < (prev.h as f64 * 0.85) as i64 {
            curr.w = prev.w;
            curr.h = prev.h;
        }
    }

    boxes
}

/// キーフレームが多すぎて filter_complex の式が肥大化しないよう、先頭・末尾を残しつつ
/// 均等な間隔で `MAX_KEYFRAMES` 件まで間引く。
pub(crate) fn downsample(boxes: &[TrackedBox], fps: f64, time_offset: f64) -> Vec<TrackKeyframe> {
    if boxes.is_empty() {
        return Vec::new();
    }
    let to_keyframe = |i: usize, b: &TrackedBox| TrackKeyframe {
        t: time_offset + i as f64 / fps,
        x: b.x as f64,
        y: b.y as f64,
        width: b.w as f64,
        height: b.h as f64,
    };

    if boxes.len() <= MAX_KEYFRAMES {
        return boxes.iter().enumerate().map(|(i, b)| to_keyframe(i, b)).collect();
    }

    let last = boxes.len() - 1;
    (0..MAX_KEYFRAMES)
        .map(|k| {
            let i = (k * last) / (MAX_KEYFRAMES - 1);
            to_keyframe(i, &boxes[i])
        })
        .collect()
}

// NOTE: 元のTauri版にあった `track_region`(ffmpeg CLIをサブプロセスで呼び、
// `-f rawvideo -vf format=gray` でグレースケールのフレーム列をパイプ読みしていた部分)は
// ここでは移植しない。マイルストーン5でffmpeg-nextによるデコードに置き換え、
// media.rsから`track_frames`/`downsample`を呼ぶ形にする。

#[cfg(test)]
mod tests {
    use super::*;

    /// 幅`w`高さ`h`の単色グレー背景に、`(bx,by)`から`(size×size)`の白いブロックを
    /// 置いたテストフレームを1枚作る。
    fn make_frame(w: i64, h: i64, bx: i64, by: i64, size: i64) -> Vec<u8> {
        let mut buf = vec![20u8; (w * h) as usize];
        for row in 0..size {
            let start = ((by + row) * w + bx) as usize;
            for px in buf[start..start + size as usize].iter_mut() {
                *px = 220;
            }
        }
        buf
    }

    /// `w`×`h`の単色グレー背景に、中心が`(cx,cy)`固定で辺の長さが`size`の正方形ブロックを
    /// 置いたフレームを作る(拡大・縮小のテスト用: サイズが変わっても中心は動かさない)。
    fn make_centered_frame(w: i64, h: i64, cx: i64, cy: i64, size: i64) -> Vec<u8> {
        make_frame(w, h, cx - size / 2, cy - size / 2, size)
    }

    fn tb(x: i64, y: i64, w: i64, h: i64) -> TrackedBox {
        TrackedBox { x, y, w, h }
    }

    #[test]
    fn tracks_a_block_moving_in_a_straight_line() {
        let frames = (0..5).map(|i| make_frame(100, 100, 10 + i * 5, 10, 20));
        let boxes = track_frames(frames, 100, 100, 10, 10, 20, 20, DEFAULT_SEARCH_RADIUS);
        let positions: Vec<(i64, i64)> = boxes.iter().map(|b| (b.x, b.y)).collect();
        assert_eq!(positions, vec![(10, 10), (15, 10), (20, 10), (25, 10), (30, 10)]);
        assert!(boxes.iter().all(|b| b.w == 20 && b.h == 20), "動きだけなら大きさは変わらない");
    }

    #[test]
    fn tracks_diagonal_motion_within_search_radius() {
        let frames = (0..4).map(|i| make_frame(100, 100, 10 + i * 4, 10 + i * 3, 15));
        let boxes = track_frames(frames, 100, 100, 10, 10, 15, 15, DEFAULT_SEARCH_RADIUS);
        let positions: Vec<(i64, i64)> = boxes.iter().map(|b| (b.x, b.y)).collect();
        assert_eq!(positions, vec![(10, 10), (14, 13), (18, 16), (22, 19)]);
    }

    #[test]
    fn stays_put_when_the_block_does_not_move() {
        let frames = (0..3).map(|_| make_frame(50, 50, 5, 5, 10));
        let boxes = track_frames(frames, 50, 50, 5, 5, 10, 10, DEFAULT_SEARCH_RADIUS);
        let positions: Vec<(i64, i64)> = boxes.iter().map(|b| (b.x, b.y)).collect();
        assert_eq!(positions, vec![(5, 5), (5, 5), (5, 5)]);
    }

    #[test]
    fn stops_tracking_after_losing_the_object_for_several_frames() {
        let good = || make_frame(100, 100, 40, 40, 20);
        let blank = || vec![20u8; (100 * 100) as usize];
        let frames = vec![good(), good(), blank(), blank(), blank(), blank(), blank(), blank()];
        let boxes = track_frames(frames.into_iter(), 100, 100, 40, 40, 20, 20, DEFAULT_SEARCH_RADIUS);
        assert_eq!(boxes.len(), 2);
    }

    #[test]
    fn keeps_tracking_through_a_brief_one_frame_mismatch() {
        let good = || make_frame(100, 100, 40, 40, 20);
        let blank = || vec![20u8; (100 * 100) as usize];
        let frames = vec![good(), good(), blank(), good(), good()];
        let boxes = track_frames(frames.into_iter(), 100, 100, 40, 40, 20, 20, DEFAULT_SEARCH_RADIUS);
        assert_eq!(boxes.len(), 5, "1フレームの一時的な不一致だけでは打ち切られないはず");
    }

    #[test]
    fn clamps_search_window_to_frame_bounds_near_the_edge() {
        let frames = (0..3).map(|_| make_frame(40, 40, 25, 10, 15));
        let boxes = track_frames(frames, 40, 40, 25, 10, 15, 15, DEFAULT_SEARCH_RADIUS);
        for b in &boxes {
            assert!(b.x + b.w <= 40);
        }
    }

    #[test]
    fn larger_search_radius_can_follow_faster_motion() {
        let make_frames = || (0..4).map(|i| make_frame(200, 100, 10 + i * 30, 10, 15));
        let slow = track_frames(make_frames(), 200, 100, 10, 10, 15, 15, DEFAULT_SEARCH_RADIUS);
        assert_ne!(slow.last().unwrap().x, 10 + 3 * 30, "既定半径では追いつけないはず");

        let fast = track_frames(make_frames(), 200, 100, 10, 10, 15, 15, 40);
        let positions: Vec<(i64, i64)> = fast.iter().map(|b| (b.x, b.y)).collect();
        assert_eq!(positions, vec![(10, 10), (40, 10), (70, 10), (100, 10)]);
    }

    #[test]
    fn search_radius_is_clamped_to_a_sane_range() {
        assert_eq!((0i64).clamp(MIN_SEARCH_RADIUS, MAX_SEARCH_RADIUS), MIN_SEARCH_RADIUS);
        assert_eq!((10_000i64).clamp(MIN_SEARCH_RADIUS, MAX_SEARCH_RADIUS), MAX_SEARCH_RADIUS);
    }

    #[test]
    fn sad_stride_does_not_subsample_small_templates() {
        assert_eq!(sad_stride(20), 1);
        assert_eq!(sad_stride(48), 1);
    }

    #[test]
    fn sad_stride_subsamples_large_templates_to_bound_cost() {
        assert_eq!(sad_stride(480), 10);
        assert!(sad_stride(960) > sad_stride(480), "範囲が大きいほど間引き幅も大きくなる");
    }

    #[test]
    fn tracks_correctly_even_with_a_large_striding_template() {
        let size = 60; // SAD_SAMPLE_TARGET(48)を超えるサイズでstrideが1にならないようにする
        let frames = (0..3).map(|i| make_frame(300, 300, 50 + i * 10, 50, size));
        let boxes = track_frames(frames, 300, 300, 50, 50, size, size, DEFAULT_SEARCH_RADIUS);
        let positions: Vec<(i64, i64)> = boxes.iter().map(|b| (b.x, b.y)).collect();
        assert_eq!(positions, vec![(50, 50), (60, 50), (70, 50)]);
    }

    #[test]
    fn grows_to_follow_an_enlarging_subject() {
        let frames = [20i64, 24, 29, 35].map(|size| make_centered_frame(200, 200, 100, 100, size));
        let boxes = track_frames(frames.into_iter(), 200, 200, 90, 90, 20, 20, DEFAULT_SEARCH_RADIUS);
        assert_eq!(boxes[0], tb(90, 90, 20, 20));
        let sizes: Vec<i64> = boxes.iter().map(|b| b.w).collect();
        for pair in sizes.windows(2) {
            assert!(pair[1] >= pair[0], "サイズは単調増加するはず: {sizes:?}");
        }
        assert!(*sizes.last().unwrap() >= 25, "最終的に元より拡大しているはず: {sizes:?}");
    }

    #[test]
    fn size_never_exceeds_max_size_ratio_even_on_uniform_background() {
        let w0 = 20;
        let frames = (0..50).map(|_| vec![100u8; (400 * 400) as usize]);
        let boxes = track_frames(frames, 400, 400, 190, 190, w0, w0, DEFAULT_SEARCH_RADIUS);
        let max_seen = boxes.iter().map(|b| b.w.max(b.h)).max().unwrap();
        let allowed_max = (w0 as f64 * MAX_SIZE_RATIO).round() as i64;
        assert!(
            max_seen <= allowed_max,
            "サイズが上限({allowed_max}px)を超えて暴走した: {max_seen}px"
        );
    }

    #[test]
    fn shrinks_to_follow_a_receding_subject() {
        let frames = [30i64, 27, 24, 21].map(|size| make_centered_frame(200, 200, 100, 100, size));
        let boxes = track_frames(frames.into_iter(), 200, 200, 85, 85, 30, 30, DEFAULT_SEARCH_RADIUS);
        let sizes: Vec<i64> = boxes.iter().map(|b| b.w).collect();
        for pair in sizes.windows(2) {
            assert!(pair[1] <= pair[0], "サイズは単調減少するはず: {sizes:?}");
        }
        assert!(*sizes.last().unwrap() <= 25, "最終的に十分縮小しているはず: {sizes:?}");
    }

    #[test]
    fn box_stays_centered_when_size_changes() {
        let frames = [20i64, 30].map(|size| make_centered_frame(200, 200, 100, 100, size));
        let boxes = track_frames(frames.into_iter(), 200, 200, 90, 90, 20, 20, DEFAULT_SEARCH_RADIUS);
        let grown = boxes.last().unwrap();
        let cx = grown.x + grown.w / 2;
        let cy = grown.y + grown.h / 2;
        assert!((cx - 100).abs() <= 5, "中心xがずれすぎ: {cx}");
        assert!((cy - 100).abs() <= 5, "中心yがずれすぎ: {cy}");
    }

    #[test]
    fn resize_nearest_preserves_dimensions_and_samples_reasonably() {
        let src = vec![0u8, 255, 255, 0]; // 2x2: [0,255 / 255,0]
        let dst = resize_nearest(&src, 2, 2, 4, 4);
        assert_eq!(dst.len(), 16);
        assert_eq!(dst[0], 0);
        assert_eq!(dst[3], 255);
        assert_eq!(dst[12], 255);
        assert_eq!(dst[15], 0);
    }

    #[test]
    fn downsample_keeps_all_points_when_under_the_limit() {
        let boxes: Vec<TrackedBox> = (0..10).map(|i| tb(i, 0, 20, 20)).collect();
        let kfs = downsample(&boxes, 30.0, 0.0);
        assert_eq!(kfs.len(), 10);
        assert_eq!(kfs[0].t, 0.0);
        assert!((kfs[9].t - 9.0 / 30.0).abs() < 1e-9);
        assert_eq!(kfs[0].width, 20.0);
    }

    #[test]
    fn downsample_caps_large_tracks_and_keeps_endpoints() {
        let boxes: Vec<TrackedBox> = (0..500).map(|i| tb(i, 0, 20, 20)).collect();
        let kfs = downsample(&boxes, 30.0, 0.0);
        assert_eq!(kfs.len(), MAX_KEYFRAMES);
        assert_eq!(kfs[0].x, 0.0);
        assert_eq!(kfs.last().unwrap().x, 499.0);
    }

    #[test]
    fn downsample_applies_time_offset_for_absolute_source_time() {
        let boxes = vec![tb(1, 2, 20, 20), tb(3, 4, 20, 20)];
        let kfs = downsample(&boxes, 10.0, 2.5);
        assert_eq!(kfs[0].t, 2.5);
        assert!((kfs[1].t - 2.6).abs() < 1e-9);
    }

    #[test]
    fn downsample_of_empty_track_is_empty() {
        assert!(downsample(&[], 30.0, 0.0).is_empty());
    }
}
