//! ライブプレビュー(スクラブ/再生中)用の近似ぼかし/モザイク。実際の書き出し・
//! 「プレビュー生成」ボタンは`media::render_effect_preview`/`media::export`が本物の
//! ffmpegフィルタグラフを通すのに対し、こちらはCPU側の簡易後処理(旧Tauri版の
//! Canvas2D近似プレビューと同じ位置づけ)。RGBAバッファに対してその場で(in-place)適用する。

fn pixel_index(width: u32, x: u32, y: u32) -> usize {
    ((y * width + x) * 4) as usize
}

/// `rgba`(width×height、4byte/px)のうち`(region_x,region_y)`から`region_w×region_h`の
/// 範囲だけに、近似的なぼかし/モザイクを適用する。範囲は画像境界にクランプする。
pub fn apply_region(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    region_x: u32,
    region_y: u32,
    region_w: u32,
    region_h: u32,
    effect: &str,
    intensity: f64,
) {
    let x0 = region_x.min(width);
    let y0 = region_y.min(height);
    let x1 = (region_x.saturating_add(region_w)).min(width);
    let y1 = (region_y.saturating_add(region_h)).min(height);
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    match effect {
        "blur" => box_blur(rgba, width, x0, y0, x1, y1, ((intensity * 0.6).round() as u32).max(1)),
        "mosaic" => pixelate(rgba, width, x0, y0, x1, y1, (intensity.round() as u32).max(1)),
        _ => {}
    }
}

fn pixelate(rgba: &mut [u8], width: u32, x0: u32, y0: u32, x1: u32, y1: u32, block: u32) {
    let mut by = y0;
    while by < y1 {
        let bh = block.min(y1 - by);
        let mut bx = x0;
        while bx < x1 {
            let bw = block.min(x1 - bx);
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for y in by..by + bh {
                for x in bx..bx + bw {
                    let idx = pixel_index(width, x, y);
                    for c in 0..4 {
                        sum[c] += rgba[idx + c] as u32;
                    }
                    count += 1;
                }
            }
            let avg = [
                (sum[0] / count) as u8,
                (sum[1] / count) as u8,
                (sum[2] / count) as u8,
                (sum[3] / count) as u8,
            ];
            for y in by..by + bh {
                for x in bx..bx + bw {
                    let idx = pixel_index(width, x, y);
                    rgba[idx..idx + 4].copy_from_slice(&avg);
                }
            }
            bx += block;
        }
        by += block;
    }
}

/// 分離型ボックスブラー(水平→垂直)。範囲外の元画素は読まないよう、対象範囲だけを
/// 一旦コピーしてから処理する(書き込みながら読むと結果が汚れるため)。
fn box_blur(rgba: &mut [u8], width: u32, x0: u32, y0: u32, x1: u32, y1: u32, radius: u32) {
    let sub_w = (x1 - x0) as usize;
    let sub_h = (y1 - y0) as usize;
    let r = radius as usize;

    let mut src = vec![0u8; sub_w * sub_h * 4];
    for y in 0..sub_h {
        let row_start = pixel_index(width, x0, y0 + y as u32);
        src[y * sub_w * 4..y * sub_w * 4 + sub_w * 4].copy_from_slice(&rgba[row_start..row_start + sub_w * 4]);
    }

    let mut tmp = vec![0u8; sub_w * sub_h * 4];
    for y in 0..sub_h {
        for x in 0..sub_w {
            let xi_min = x.saturating_sub(r);
            let xi_max = (x + r).min(sub_w - 1);
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for xi in xi_min..=xi_max {
                let idx = (y * sub_w + xi) * 4;
                for c in 0..4 {
                    sum[c] += src[idx + c] as u32;
                }
                count += 1;
            }
            let idx = (y * sub_w + x) * 4;
            for c in 0..4 {
                tmp[idx + c] = (sum[c] / count) as u8;
            }
        }
    }

    for y in 0..sub_h {
        let yi_min = y.saturating_sub(r);
        let yi_max = (y + r).min(sub_h - 1);
        for x in 0..sub_w {
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for yi in yi_min..=yi_max {
                let idx = (yi * sub_w + x) * 4;
                for c in 0..4 {
                    sum[c] += tmp[idx + c] as u32;
                }
                count += 1;
            }
            let out_idx = pixel_index(width, x0 + x as u32, y0 + y as u32);
            for c in 0..4 {
                rgba[out_idx + c] = (sum[c] / count) as u8;
            }
        }
    }
}
