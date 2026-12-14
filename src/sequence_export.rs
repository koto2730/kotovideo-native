//! シーケンス(複数クリップ)書き出し。2段階で行う:
//!
//! 1. **正規化(stage 1)**: クリップごとに、範囲エフェクト適用+トリム+目標解像度/fpsへの
//!    リサイズ(レターボックス)+音声44.1kHz/stereo化(音声が無ければ無音を合成)を行い、
//!    一時ファイルへ書き出す。この時点で全クリップが同じ解像度/fps/音声形式に揃う。
//! 2. **クロスフェード結合(stage 2)**: 正規化済みの一時ファイルを順番に読み、隣接クリップの
//!    境界だけ2つのデコーダを同時に進めてxfade/acrossfadeフィルタグラフに通し、それ以外は
//!    単純に1本のデコーダから読んだフレームをそのままエンコードする。
//!
//! ffmpeg CLIの`-filter_complex`はこの「複数入力を同時に読み進める」スケジューリングを
//! 内部で自動的にやってくれるが、`ffmpeg-next`が直接叩くlibavfilterの生APIにはその機能が
//! 無いため、ここでは「常に高々2本のデコーダだけを相手にする」設計にしてスケジューリングを
//! 単純化している。
use crate::effects::{build_filter, EffectRegion};
use crate::media::{self, ExportProgress};
use crate::sequence::SequenceClipInput;
use ffmpeg_next as ffmpeg;

use ffmpeg::codec::{self, encoder};
use ffmpeg::filter::Graph;
use ffmpeg::format::{self, Pixel};
use ffmpeg::media::Type as MediaType;
use ffmpeg::software::scaling::{context::Context as ScaleContext, flag::Flags as ScaleFlags};
use ffmpeg::util::frame::{audio::Audio as AudioFrame, video::Video as VideoFrame};
use ffmpeg::{ChannelLayout, Dictionary, Rational};
use std::path::PathBuf;

const NORMALIZED_SAMPLE_RATE: u32 = 44100;

fn normalize_filter_spec(
    regions: &[EffectRegion],
    time_offset: f64,
    source_fps: f64,
    target_w: u32,
    target_h: u32,
    target_fps: f64,
) -> Result<String, String> {
    let norm = format!(
        "scale={target_w}:{target_h}:force_original_aspect_ratio=decrease,pad={target_w}:{target_h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={target_fps}"
    );
    if regions.is_empty() {
        Ok(format!("[0:v]{norm}[out]"))
    } else {
        let eff = build_filter(regions, "0:v", "", "eff", time_offset, source_fps)?;
        Ok(format!("{eff};[eff]{norm}[out]"))
    }
}

fn export_normalized_image_clip(
    clip: &SequenceClipInput,
    output_path: &str,
    target_width: u32,
    target_height: u32,
    target_fps: f64,
) -> Result<(), String> {
    ffmpeg::init().map_err(|e| media::video_error("ffmpegの初期化に失敗しました", e))?;

    let img = image::open(&clip.input).map_err(|e| format!("画像を開けませんでした: {e}"))?.to_rgba8();
    let (src_w, src_h) = img.dimensions();
    let mut raw_rgba = img.into_raw();

    // ぼかし・モザイク領域の適用
    for region in &clip.effect_regions {
        let rx = (region.x as u32).min(src_w);
        let ry = (region.y as u32).min(src_h);
        let rw = (region.width as u32).min(src_w.saturating_sub(rx));
        let rh = (region.height as u32).min(src_h.saturating_sub(ry));
        if rw > 0 && rh > 0 {
            crate::approx_effect::apply_region(
                &mut raw_rgba,
                src_w,
                src_h,
                rx,
                ry,
                rw,
                rh,
                &region.effect,
                region.intensity,
            );
        }
    }

    // RGBA VideoFrame の作成
    let mut src_frame = VideoFrame::new(Pixel::RGBA, src_w, src_h);
    let src_stride = src_frame.stride(0);
    let src_data = src_frame.data_mut(0);
    for row in 0..src_h as usize {
        let src_row = &raw_rgba[row * src_w as usize * 4..(row + 1) * src_w as usize * 4];
        src_data[row * src_stride..row * src_stride + src_w as usize * 4].copy_from_slice(src_row);
    }

    // 目標解像度 (target_width x target_height, YUV420P) へのスケーラー
    let scale = (target_width as f64 / src_w as f64).min(target_height as f64 / src_h as f64);
    let scaled_w = ((src_w as f64 * scale).round() as u32 / 2) * 2;
    let scaled_h = ((src_h as f64 * scale).round() as u32 / 2) * 2;
    let pad_x = ((target_width.saturating_sub(scaled_w)) / 4) * 2;
    let pad_y = ((target_height.saturating_sub(scaled_h)) / 4) * 2;

    let mut scaler = ScaleContext::get(
        Pixel::RGBA,
        src_w,
        src_h,
        Pixel::YUV420P,
        scaled_w.max(2),
        scaled_h.max(2),
        ScaleFlags::BICUBIC,
    )
    .map_err(|e| media::video_error("スケーラ作成に失敗しました", e))?;

    let mut scaled_yuv = VideoFrame::empty();
    scaler.run(&src_frame, &mut scaled_yuv).map_err(|e| media::video_error("スケーリングに失敗しました", e))?;

    // 黒背景の target_width x target_height YUV420P フレームを作成して中央配置
    let mut final_yuv = VideoFrame::new(Pixel::YUV420P, target_width, target_height);
    for row in 0..target_height as usize {
        let stride = final_yuv.stride(0);
        let data = &mut final_yuv.data_mut(0)[row * stride..row * stride + target_width as usize];
        data.fill(16);
    }
    for plane in 1..=2 {
        for row in 0..(target_height as usize / 2) {
            let stride = final_yuv.stride(plane);
            let data = &mut final_yuv.data_mut(plane)[row * stride..row * stride + (target_width as usize / 2)];
            data.fill(128);
        }
    }

    for row in 0..scaled_h as usize {
        let src_stride = scaled_yuv.stride(0);
        let dst_stride = final_yuv.stride(0);
        let src_row = &scaled_yuv.data(0)[row * src_stride..row * src_stride + scaled_w as usize];
        let dst_offset = (row + pad_y as usize) * dst_stride + pad_x as usize;
        final_yuv.data_mut(0)[dst_offset..dst_offset + scaled_w as usize].copy_from_slice(src_row);
    }
    for plane in 1..=2 {
        for row in 0..(scaled_h as usize / 2) {
            let src_stride = scaled_yuv.stride(plane);
            let dst_stride = final_yuv.stride(plane);
            let src_row = &scaled_yuv.data(plane)[row * src_stride..row * src_stride + (scaled_w as usize / 2)];
            let dst_offset = (row + (pad_y as usize / 2)) * dst_stride + (pad_x as usize / 2);
            final_yuv.data_mut(plane)[dst_offset..dst_offset + (scaled_w as usize / 2)].copy_from_slice(src_row);
        }
    }

    let mut octx = format::output(output_path).map_err(|e| media::video_error("中間ファイルを作成できませんでした", e))?;
    let global_header = octx.format().flags().contains(format::Flags::GLOBAL_HEADER);

    let codec_h264 = encoder::find(codec::Id::H264);
    let mut video_ost = octx.add_stream(codec_h264).map_err(|e| media::video_error("出力ストリーム作成に失敗しました", e))?;
    let mut venc = codec::context::Context::new_with_codec(codec_h264.ok_or_else(|| "H.264エンコーダが見つかりません".to_string())?)
        .encoder()
        .video()
        .map_err(|e| media::video_error("エンコーダ初期化に失敗しました", e))?;
    venc.set_height(target_height);
    venc.set_width(target_width);
    venc.set_format(Pixel::YUV420P);
    let time_base = Rational(1, target_fps.round() as i32);
    venc.set_time_base(time_base);
    venc.set_frame_rate(Some(Rational(target_fps.round() as i32, 1)));
    if global_header {
        venc.set_flags(codec::Flags::GLOBAL_HEADER);
    }
    let mut vopts = Dictionary::new();
    vopts.set("preset", "veryfast");
    vopts.set("crf", "16");
    let mut video_encoder = venc.open_with(vopts).map_err(|e| media::video_error("H.264エンコーダを開けませんでした", e))?;
    video_ost.set_parameters(&video_encoder);
    let video_ost_index = video_ost.index();

    let codec_aac = encoder::find(codec::Id::AAC).ok_or_else(|| "AACエンコーダが見つかりません".to_string())?;
    let codec_audio = codec_aac.audio().map_err(|e| media::video_error("AACエンコーダ初期化に失敗しました", e))?;
    let mut audio_ost = octx.add_stream(codec_aac).map_err(|e| media::video_error("音声出力ストリーム作成に失敗しました", e))?;
    let mut aenc = codec::context::Context::new_with_codec(codec_aac)
        .encoder()
        .audio()
        .map_err(|e| media::video_error("音声エンコーダ初期化に失敗しました", e))?;
    aenc.set_rate(NORMALIZED_SAMPLE_RATE as i32);
    aenc.set_channel_layout(ChannelLayout::STEREO);
    let sample_fmt = codec_audio.formats().ok_or_else(|| "AACフォーマットエラー".to_string())?.next().ok_or_else(|| "AACフォーマットなし".to_string())?;
    aenc.set_format(sample_fmt);
    aenc.set_time_base((1, NORMALIZED_SAMPLE_RATE as i32));
    if global_header {
        aenc.set_flags(codec::Flags::GLOBAL_HEADER);
    }
    let mut audio_encoder = aenc.open().map_err(|e| media::video_error("AACエンコーダを開けませんでした", e))?;
    audio_ost.set_parameters(&audio_encoder);
    let audio_ost_index = audio_ost.index();

    octx.write_header().map_err(|e| media::video_error("出力ヘッダ書き込みに失敗しました", e))?;
    let video_ost_time_base = octx.stream(video_ost_index).unwrap().time_base();
    let audio_ost_time_base = octx.stream(audio_ost_index).unwrap().time_base();

    let duration = (clip.end - clip.start).max(0.1);
    let total_frames = (duration * target_fps).round() as i64;

    for i in 0..total_frames {
        final_yuv.set_pts(Some(i));
        video_encoder.send_frame(&final_yuv).map_err(|e| media::video_error("映像エンコードエラー", e))?;
        let mut encoded = ffmpeg::Packet::empty();
        while video_encoder.receive_packet(&mut encoded).is_ok() {
            encoded.set_stream(video_ost_index);
            encoded.rescale_ts(time_base, video_ost_time_base);
            encoded.write_interleaved(&mut octx).map_err(|e| media::video_error("映像書き込みエラー", e))?;
        }
    }
    video_encoder.send_eof().map_err(|e| media::video_error("映像フラッシュエラー", e))?;
    let mut encoded = ffmpeg::Packet::empty();
    while video_encoder.receive_packet(&mut encoded).is_ok() {
        encoded.set_stream(video_ost_index);
        encoded.rescale_ts(time_base, video_ost_time_base);
        encoded.write_interleaved(&mut octx).map_err(|e| media::video_error("映像書き込みエラー", e))?;
    }

    let frame_size = if audio_encoder.frame_size() > 0 { audio_encoder.frame_size() as usize } else { 1024 };
    let total_samples = (duration * NORMALIZED_SAMPLE_RATE as f64) as usize;
    let mut sent_samples = 0;
    while sent_samples < total_samples {
        let this_samples = (total_samples - sent_samples).min(frame_size);
        let mut aframe = ffmpeg::util::frame::Audio::new(sample_fmt, this_samples, ChannelLayout::STEREO);
        aframe.set_rate(NORMALIZED_SAMPLE_RATE);
        aframe.set_pts(Some(sent_samples as i64));
        for ch in 0..2 {
            aframe.data_mut(ch).fill(0);
        }
        audio_encoder.send_frame(&aframe).map_err(|e| media::video_error("音声エンコードエラー", e))?;
        let mut encoded = ffmpeg::Packet::empty();
        while audio_encoder.receive_packet(&mut encoded).is_ok() {
            encoded.set_stream(audio_ost_index);
            encoded.rescale_ts(Rational(1, NORMALIZED_SAMPLE_RATE as i32), audio_ost_time_base);
            encoded.write_interleaved(&mut octx).map_err(|e| media::video_error("音声書き込みエラー", e))?;
        }
        sent_samples += this_samples;
    }
    audio_encoder.send_eof().map_err(|e| media::video_error("音声フラッシュエラー", e))?;
    let mut encoded = ffmpeg::Packet::empty();
    while audio_encoder.receive_packet(&mut encoded).is_ok() {
        encoded.set_stream(audio_ost_index);
        encoded.rescale_ts(Rational(1, NORMALIZED_SAMPLE_RATE as i32), audio_ost_time_base);
        encoded.write_interleaved(&mut octx).map_err(|e| media::video_error("音声書き込みエラー", e))?;
    }

    octx.write_trailer().map_err(|e| media::video_error("出力トレイラ書き込みエラー", e))?;
    Ok(())
}

/// クリップ1本を「エフェクト適用+目標解像度/fpsへの正規化」まで済ませた中間ファイルとして
/// 書き出す。音声は常に44.1kHz/stereoのAACにする(元クリップに音声が無ければ無音を合成)。
fn export_normalized_clip(
    clip: &SequenceClipInput,
    output_path: &str,
    target_width: u32,
    target_height: u32,
    target_fps: f64,
) -> Result<(), String> {
    if clip.is_image || crate::fs_tree::is_image_file(&clip.input) {
        return export_normalized_image_clip(clip, output_path, target_width, target_height, target_fps);
    }
    let mut ictx = format::input(&clip.input).map_err(|e| media::video_error("動画を開けませんでした", e))?;
    let video_stream = ictx
        .streams()
        .best(MediaType::Video)
        .ok_or_else(|| "映像ストリームが見つかりません".to_string())?;
    let video_stream_index = video_stream.index();
    let video_time_base = video_stream.time_base();
    let video_parameters = video_stream.parameters();

    let audio_source =
        if clip.has_audio { ictx.streams().best(MediaType::Audio).map(|s| (s.index(), s.time_base(), s.parameters())) } else { None };
    let mut video_decoder = codec::context::Context::from_parameters(video_parameters)
        .map_err(|e| media::video_error("デコーダの初期化に失敗しました", e))?
        .decoder()
        .video()
        .map_err(|e| media::video_error("映像デコーダを開けませんでした", e))?;

    let filter_spec = normalize_filter_spec(&clip.effect_regions, clip.start, clip.fps, target_width, target_height, target_fps)?;
    let mut video_graph = media::build_graph(&video_decoder, video_time_base, &filter_spec)?;
    // `fps`フィルタ(正規化の一部)はグラフ内部でtime_baseを入力(video_time_base)から
    // 変えてしまうことがある。エンコーダ/rescale_tsには実際にフレームへ書き込まれる
    // このグラフの"出力側"time_baseを使う必要があり、混同するとptsが実時間と全く違う
    // 刻みになる(実機で、90000分の1のまま前提にした結果1フレームあたり6/90000秒
    // 進むだけになり、クリップ全体が"トランジション開始前"の範囲に収まってしまうバグを確認した)。
    let video_graph_out_time_base = video_graph.get("out").unwrap().sink().time_base();

    let mut octx = format::output(output_path).map_err(|e| media::video_error("中間ファイルを作成できませんでした", e))?;
    let global_header = octx.format().flags().contains(format::Flags::GLOBAL_HEADER);

    let codec_h264 = encoder::find(codec::Id::H264);
    let mut video_ost = octx
        .add_stream(codec_h264)
        .map_err(|e| media::video_error("出力ストリームの作成に失敗しました", e))?;
    let mut venc = codec::context::Context::new_with_codec(codec_h264.ok_or_else(|| "H.264エンコーダが見つかりません".to_string())?)
        .encoder()
        .video()
        .map_err(|e| media::video_error("エンコーダの初期化に失敗しました", e))?;
    venc.set_height(target_height);
    venc.set_width(target_width);
    venc.set_format(Pixel::YUV420P);
    venc.set_time_base(video_graph_out_time_base);
    venc.set_frame_rate(video_decoder.frame_rate());
    if global_header {
        venc.set_flags(codec::Flags::GLOBAL_HEADER);
    }
    let mut vopts = Dictionary::new();
    vopts.set("preset", "veryfast");
    vopts.set("crf", "16");
    let mut video_encoder = venc.open_with(vopts).map_err(|e| media::video_error("H.264エンコーダを開けませんでした", e))?;
    video_ost.set_parameters(&video_encoder);
    let video_ost_index = video_ost.index();

    let codec_aac = encoder::find(codec::Id::AAC).ok_or_else(|| "AACエンコーダが見つかりません".to_string())?;
    let codec_audio = codec_aac.audio().map_err(|e| media::video_error("AACエンコーダの初期化に失敗しました", e))?;
    let mut audio_ost = octx.add_stream(codec_aac).map_err(|e| media::video_error("音声出力ストリームの作成に失敗しました", e))?;
    let mut aenc = codec::context::Context::new_with_codec(codec_aac)
        .encoder()
        .audio()
        .map_err(|e| media::video_error("音声エンコーダの初期化に失敗しました", e))?;
    aenc.set_rate(NORMALIZED_SAMPLE_RATE as i32);
    aenc.set_channel_layout(ChannelLayout::STEREO);
    let sample_fmt = codec_audio
        .formats()
        .ok_or_else(|| "AACエンコーダの対応フォーマットを取得できません".to_string())?
        .next()
        .ok_or_else(|| "AACエンコーダの対応フォーマットがありません".to_string())?;
    aenc.set_format(sample_fmt);
    aenc.set_time_base((1, NORMALIZED_SAMPLE_RATE as i32));
    if global_header {
        aenc.set_flags(codec::Flags::GLOBAL_HEADER);
    }
    let mut audio_encoder = aenc.open().map_err(|e| media::video_error("AACエンコーダを開けませんでした", e))?;
    audio_ost.set_parameters(&audio_encoder);
    let audio_ost_index = audio_ost.index();

    octx.write_header().map_err(|e| media::video_error("出力ヘッダの書き込みに失敗しました", e))?;
    let video_ost_time_base = octx.stream(video_ost_index).unwrap().time_base();
    let audio_ost_time_base = octx.stream(audio_ost_index).unwrap().time_base();

    let start_ts = (clip.start * f64::from(ffmpeg::ffi::AV_TIME_BASE)) as i64;
    ictx.seek(start_ts, ..start_ts).map_err(|e| media::video_error("シークに失敗しました", e))?;
    video_decoder.flush();

    let rational_to_seconds = |r: Rational| r.numerator() as f64 / r.denominator() as f64;
    let video_pts_to_seconds = |pts: i64| pts as f64 * rational_to_seconds(video_time_base);

    let send_video = |video_encoder: &mut encoder::Video, octx: &mut format::context::Output, frame: &VideoFrame| -> Result<(), String> {
        video_encoder.send_frame(frame).map_err(|e| media::video_error("映像エンコードに失敗しました", e))?;
        let mut encoded = ffmpeg::Packet::empty();
        while video_encoder.receive_packet(&mut encoded).is_ok() {
            encoded.set_stream(video_ost_index);
            encoded.rescale_ts(video_graph_out_time_base, video_ost_time_base);
            encoded.write_interleaved(octx).map_err(|e| media::video_error("映像パケットの書き込みに失敗しました", e))?;
        }
        Ok(())
    };
    let send_audio = |audio_encoder: &mut encoder::Audio, octx: &mut format::context::Output, frame: &AudioFrame| -> Result<(), String> {
        audio_encoder.send_frame(frame).map_err(|e| media::video_error("音声エンコードに失敗しました", e))?;
        let mut encoded = ffmpeg::Packet::empty();
        while audio_encoder.receive_packet(&mut encoded).is_ok() {
            encoded.set_stream(audio_ost_index);
            encoded.rescale_ts((1, NORMALIZED_SAMPLE_RATE as i32), audio_ost_time_base);
            encoded.write_interleaved(octx).map_err(|e| media::video_error("音声パケットの書き込みに失敗しました", e))?;
        }
        Ok(())
    };

    // --- 音声: 実データがあればデコード+リサンプル、無ければ無音を合成 ---
    struct AudioPipeline {
        stream_index: usize,
        time_base: Rational,
        decoder: ffmpeg::decoder::Audio,
        graph: Graph,
    }
    let mut audio = match audio_source {
        Some((stream_index, time_base, parameters)) => {
            let decoder = codec::context::Context::from_parameters(parameters)
                .map_err(|e| media::video_error("音声デコーダの初期化に失敗しました", e))?
                .decoder()
                .audio()
                .map_err(|e| media::video_error("音声デコーダを開けませんでした", e))?;
            let graph = media::build_audio_resample_graph(&decoder, sample_fmt.name(), NORMALIZED_SAMPLE_RATE)?;
            Some(AudioPipeline { stream_index, time_base, decoder, graph })
        }
        None => None,
    };

    let duration = clip.end - clip.start;
    if let Some(a) = &mut audio {
        a.decoder.flush();
    }

    let mut decoded_video = VideoFrame::empty();
    let mut video_done = false;
    let mut audio_done = audio.is_none();
    let target_audio_samples = (duration * NORMALIZED_SAMPLE_RATE as f64).round() as i64;
    let mut written_audio_samples: i64 = 0;

    'demux: loop {
        if video_done && audio_done {
            break 'demux;
        }
        let Some((s, packet)) = ictx.packets().next() else { break };

        if s.index() == video_stream_index && !video_done {
            video_decoder.send_packet(&packet).map_err(|e| media::video_error("デコードに失敗しました", e))?;
            while video_decoder.receive_frame(&mut decoded_video).is_ok() {
                let pts = decoded_video.timestamp().map(video_pts_to_seconds).unwrap_or(0.0);
                if pts < clip.start {
                    continue;
                }
                if pts >= clip.end {
                    video_done = true;
                    break;
                }
                video_graph
                    .get("0:v")
                    .ok_or_else(|| "フィルタグラフの入力コンテキストが見つかりません".to_string())?
                    .source()
                    .add(&decoded_video)
                    .map_err(|e| media::video_error("フィルタへのフレーム投入に失敗しました", e))?;
                let mut filtered = VideoFrame::empty();
                while video_graph
                    .get("out")
                    .ok_or_else(|| "フィルタグラフの出力コンテキストが見つかりません".to_string())?
                    .sink()
                    .frame(&mut filtered)
                    .is_ok()
                {
                    send_video(&mut video_encoder, &mut octx, &filtered)?;
                }
            }
            continue;
        }

        if let Some(a) = &mut audio {
            if s.index() == a.stream_index && !audio_done {
                a.decoder.send_packet(&packet).map_err(|e| media::video_error("音声デコードに失敗しました", e))?;
                let mut decoded_audio = AudioFrame::empty();
                while a.decoder.receive_frame(&mut decoded_audio).is_ok() {
                    let pts = decoded_audio.timestamp().map(|p| p as f64 * rational_to_seconds(a.time_base)).unwrap_or(0.0);
                    if pts < clip.start {
                        continue;
                    }
                    if pts >= clip.end {
                        audio_done = true;
                        break;
                    }
                    let ts = decoded_audio.timestamp();
                    decoded_audio.set_pts(ts);
                    a.graph
                        .get("in")
                        .ok_or_else(|| "音声フィルタの入力コンテキストが見つかりません".to_string())?
                        .source()
                        .add(&decoded_audio)
                        .map_err(|e| media::video_error("音声フィルタへのフレーム投入に失敗しました", e))?;
                    let mut filtered = AudioFrame::empty();
                    while a
                        .graph
                        .get("out")
                        .ok_or_else(|| "音声フィルタの出力コンテキストが見つかりません".to_string())?
                        .sink()
                        .frame(&mut filtered)
                        .is_ok()
                    {
                        written_audio_samples += filtered.samples() as i64;
                        send_audio(&mut audio_encoder, &mut octx, &filtered)?;
                    }
                }
            }
        }
    }

    // 音声パケットが不足している、あるいは音声ストリームが無い場合は無音で必要長さを補填する
    let mut remaining = target_audio_samples - written_audio_samples;
    if remaining > 0 {
        let mut audio_pts = written_audio_samples;
        let chunk = 1024usize;
        while remaining > 0 {
            let n = remaining.min(chunk as i64) as usize;
            let mut frame = AudioFrame::new(sample_fmt, n, ChannelLayout::STEREO);
            frame.set_rate(NORMALIZED_SAMPLE_RATE);
            for plane in 0..frame.planes() {
                frame.data_mut(plane).fill(0);
            }
            frame.set_pts(Some(audio_pts));
            send_audio(&mut audio_encoder, &mut octx, &frame)?;
            audio_pts += n as i64;
            remaining -= n as i64;
        }
    }

    video_decoder.send_eof().ok();
    while video_decoder.receive_frame(&mut decoded_video).is_ok() {
        // フラッシュで出てくる残りフレームも同様にフィルタへ。
        video_graph.get("0:v").unwrap().source().add(&decoded_video).ok();
    }
    let mut filtered = VideoFrame::empty();
    while video_graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
        send_video(&mut video_encoder, &mut octx, &filtered)?;
    }
    video_encoder.send_eof().ok();
    let mut encoded = ffmpeg::Packet::empty();
    while video_encoder.receive_packet(&mut encoded).is_ok() {
        encoded.set_stream(video_ost_index);
        encoded.rescale_ts(video_graph_out_time_base, video_ost_time_base);
        encoded.write_interleaved(&mut octx).map_err(|e| media::video_error("映像パケットの書き込みに失敗しました", e))?;
    }

    audio_encoder.send_eof().ok();
    let mut encoded = ffmpeg::Packet::empty();
    while audio_encoder.receive_packet(&mut encoded).is_ok() {
        encoded.set_stream(audio_ost_index);
        encoded.rescale_ts((1, NORMALIZED_SAMPLE_RATE as i32), audio_ost_time_base);
        encoded.write_interleaved(&mut octx).map_err(|e| media::video_error("音声パケットの書き込みに失敗しました", e))?;
    }

    octx.write_trailer().map_err(|e| media::video_error("出力トレイラの書き込みに失敗しました", e))?;
    Ok(())
}

/// 正規化済み中間ファイルから映像だけを生デコードする(フィルタ無し。既に目標解像度/fpsに
/// 揃っているので、以降はそのままxfadeへ渡すか、直接エンコードするだけでよい)。
struct RawVideoReader {
    ictx: format::context::Input,
    decoder: ffmpeg::decoder::Video,
    stream_index: usize,
    time_base: Rational,
}

impl RawVideoReader {
    fn open(path: &str) -> Result<Self, String> {
        let ictx = format::input(path).map_err(|e| media::video_error("中間ファイルを開けませんでした", e))?;
        let stream = ictx.streams().best(MediaType::Video).ok_or_else(|| "映像ストリームが見つかりません".to_string())?;
        let stream_index = stream.index();
        let time_base = stream.time_base();
        let decoder = codec::context::Context::from_parameters(stream.parameters())
            .map_err(|e| media::video_error("デコーダの初期化に失敗しました", e))?
            .decoder()
            .video()
            .map_err(|e| media::video_error("映像デコーダを開けませんでした", e))?;
        Ok(Self { ictx, decoder, stream_index, time_base })
    }

    fn pts_seconds(&self, pts: i64) -> f64 {
        pts as f64 * (self.time_base.numerator() as f64 / self.time_base.denominator() as f64)
    }

    /// 次のフレームを返す(pts秒も一緒に。EOFで`None`)。
    fn read_frame(&mut self) -> Result<Option<(VideoFrame, f64)>, String> {
        let mut decoded = VideoFrame::empty();
        loop {
            if self.decoder.receive_frame(&mut decoded).is_ok() {
                let pts = decoded.timestamp().map(|p| self.pts_seconds(p)).unwrap_or(0.0);
                return Ok(Some((decoded, pts)));
            }
            match self.ictx.packets().next() {
                Some((s, packet)) if s.index() == self.stream_index => {
                    self.decoder.send_packet(&packet).map_err(|e| media::video_error("デコードに失敗しました", e))?;
                }
                Some(_) => continue,
                None => {
                    self.decoder.send_eof().ok();
                    if self.decoder.receive_frame(&mut decoded).is_ok() {
                        let pts = decoded.timestamp().map(|p| self.pts_seconds(p)).unwrap_or(0.0);
                        return Ok(Some((decoded, pts)));
                    }
                    return Ok(None);
                }
            }
        }
    }
}

/// 正規化済み中間ファイルから音声だけを生デコードする(既に44.1kHz/stereoに揃っている)。
struct RawAudioReader {
    ictx: format::context::Input,
    decoder: ffmpeg::decoder::Audio,
    stream_index: usize,
    time_base: Rational,
}

impl RawAudioReader {
    fn open(path: &str) -> Result<Self, String> {
        let ictx = format::input(path).map_err(|e| media::video_error("中間ファイルを開けませんでした", e))?;
        let stream = ictx.streams().best(MediaType::Audio).ok_or_else(|| "音声ストリームが見つかりません".to_string())?;
        let stream_index = stream.index();
        let time_base = stream.time_base();
        let decoder = codec::context::Context::from_parameters(stream.parameters())
            .map_err(|e| media::video_error("音声デコーダの初期化に失敗しました", e))?
            .decoder()
            .audio()
            .map_err(|e| media::video_error("音声デコーダを開けませんでした", e))?;
        Ok(Self { ictx, decoder, stream_index, time_base })
    }

    fn pts_seconds(&self, pts: i64) -> f64 {
        pts as f64 * (self.time_base.numerator() as f64 / self.time_base.denominator() as f64)
    }

    fn read_frame(&mut self) -> Result<Option<(AudioFrame, f64)>, String> {
        let mut decoded = AudioFrame::empty();
        loop {
            if self.decoder.receive_frame(&mut decoded).is_ok() {
                let pts = decoded.timestamp().map(|p| self.pts_seconds(p)).unwrap_or(0.0);
                return Ok(Some((decoded, pts)));
            }
            match self.ictx.packets().next() {
                Some((s, packet)) if s.index() == self.stream_index => {
                    self.decoder.send_packet(&packet).map_err(|e| media::video_error("音声デコードに失敗しました", e))?;
                }
                Some(_) => continue,
                None => {
                    self.decoder.send_eof().ok();
                    if self.decoder.receive_frame(&mut decoded).is_ok() {
                        let pts = decoded.timestamp().map(|p| self.pts_seconds(p)).unwrap_or(0.0);
                        return Ok(Some((decoded, pts)));
                    }
                    return Ok(None);
                }
            }
        }
    }
}

fn build_video_transition_graph(
    width: u32,
    height: u32,
    pix_fmt: Pixel,
    fps: f64,
    transition_type: &str,
    duration: f64,
) -> Result<Graph, String> {
    let raw_pix: ffmpeg::ffi::AVPixelFormat = pix_fmt.into();
    let fps_int = fps.round() as i64;
    // xfadeは「一定フレームレート」を要求するため、time_baseだけでなくframe_rateも
    // bufferフィルタの初期化引数として明示する必要がある(無いと"current rate of 0/1 is
    // invalid"エラーになることを実機で確認した)。
    let args = format!("video_size={width}x{height}:pix_fmt={}:time_base=1/{fps_int}:frame_rate={fps_int}/1:pixel_aspect=1/1", raw_pix as i32);
    let mut graph = Graph::new();
    let buf = ffmpeg::filter::find("buffer").ok_or_else(|| "bufferフィルタが見つかりません".to_string())?;
    graph.add(&buf, "in0", &args).map_err(|e| media::video_error("トランジション入力の設定に失敗しました", e))?;
    graph.add(&buf, "in1", &args).map_err(|e| media::video_error("トランジション入力の設定に失敗しました", e))?;
    let sink = ffmpeg::filter::find("buffersink").ok_or_else(|| "buffersinkフィルタが見つかりません".to_string())?;
    graph.add(&sink, "out", "").map_err(|e| media::video_error("トランジション出力の設定に失敗しました", e))?;

    let spec = format!("[in0][in1]xfade=transition={transition_type}:duration={duration:.6}:offset=0[out]");
    graph
        .output("in0", 0)
        .and_then(|g| g.output("in1", 0))
        .and_then(|g| g.input("out", 0))
        .and_then(|g| g.parse(&spec))
        .map_err(|e| media::video_error("トランジショングラフの構築に失敗しました", e))?;
    graph.validate().map_err(|e| media::video_error("トランジショングラフの検証に失敗しました", e))?;
    Ok(graph)
}

fn build_audio_transition_graph(sample_fmt: format::Sample, rate: u32, duration: f64, encoder_frame_size: u32) -> Result<Graph, String> {
    let args = format!("time_base=1/{rate}:sample_rate={rate}:sample_fmt={}:channel_layout=stereo", sample_fmt.name());
    let mut graph = Graph::new();
    let buf = ffmpeg::filter::find("abuffer").ok_or_else(|| "abufferフィルタが見つかりません".to_string())?;
    graph.add(&buf, "in0", &args).map_err(|e| media::video_error("音声トランジション入力の設定に失敗しました", e))?;
    graph.add(&buf, "in1", &args).map_err(|e| media::video_error("音声トランジション入力の設定に失敗しました", e))?;
    let sink = ffmpeg::filter::find("abuffersink").ok_or_else(|| "abuffersinkフィルタが見つかりません".to_string())?;
    graph.add(&sink, "out", "").map_err(|e| media::video_error("音声トランジション出力の設定に失敗しました", e))?;

    let spec = format!("[in0][in1]acrossfade=d={duration:.6}[out]");
    graph
        .output("in0", 0)
        .and_then(|g| g.output("in1", 0))
        .and_then(|g| g.input("out", 0))
        .and_then(|g| g.parse(&spec))
        .map_err(|e| media::video_error("音声トランジショングラフの構築に失敗しました", e))?;
    graph.validate().map_err(|e| media::video_error("音声トランジショングラフの検証に失敗しました", e))?;

    // AAC等、固定フレームサイズを要求するエンコーダは、acrossfadeが出す任意サイズの
    // チャンクをそのまま`send_frame`されると"Invalid argument"で失敗する。abuffersinkに
    // エンコーダのframe_sizeを指定し、その単位に区切って出力させる(公式サンプル
    // transcode-audio.rsと同じパターン)。
    if encoder_frame_size > 0 {
        graph
            .get("out")
            .ok_or_else(|| "音声トランジション出力の取得に失敗しました".to_string())?
            .sink()
            .set_frame_size(encoder_frame_size);
    }
    Ok(graph)
}

struct ChainState<'a> {
    octx: &'a mut format::context::Output,
}

#[allow(clippy::too_many_arguments)]
fn run_video_chain(
    intermediates: &[PathBuf],
    durations: &[f64],
    transitions: &[(f64, &str)],
    target_width: u32,
    target_height: u32,
    target_fps: f64,
    state: &mut ChainState,
    video_encoder: &mut encoder::Video,
    video_ost_index: usize,
    video_ost_time_base: Rational,
) -> Result<(), String> {
    let frame_time_base: Rational = (1, target_fps.round() as i32).into();
    // 出力ptsは「秒数から逆算して丸める」のではなく、常に+1される整数フレームカウンタで
    // 割り当てる。fpsフィルタ後でも実際のフレーム間隔が1/fpsピッタリとは限らず
    // (浮動小数点の丸め等で稀にずれる)、秒数からの丸め方式だと2フレームが同じ出力ptsに
    // 丸められて非単調(non-strictly-monotonic PTS)になることを実機で確認したため。
    let mut output_frame_index: i64 = 0;

    let emit = |video_encoder: &mut encoder::Video, octx: &mut format::context::Output, frame: &VideoFrame, frame_index: i64| -> Result<(), String> {
        let mut f = frame.clone();
        f.set_pts(Some(frame_index));
        video_encoder.send_frame(&f).map_err(|e| media::video_error("映像エンコードに失敗しました", e))?;
        let mut encoded = ffmpeg::Packet::empty();
        while video_encoder.receive_packet(&mut encoded).is_ok() {
            encoded.set_stream(video_ost_index);
            encoded.rescale_ts(frame_time_base, video_ost_time_base);
            encoded.write_interleaved(octx).map_err(|e| media::video_error("映像パケットの書き込みに失敗しました", e))?;
        }
        Ok(())
    };

    let mut current = RawVideoReader::open(&intermediates[0].to_string_lossy())?;
    let mut index = 0usize;
    let n = intermediates.len();

    loop {
        let transition_in = if index == 0 { 0.0 } else { transitions[index - 1].0 };
        let transition_out = if index < n - 1 { transitions[index].0 } else { 0.0 };
        let plain_end = durations[index] - transition_out;

        // --- 単純区間: そのままエンコード ---
        loop {
            let Some((frame, pts)) = current.read_frame()? else { break };
            if pts < transition_in {
                continue;
            }
            if pts >= plain_end {
                break;
            }
            emit(video_encoder, state.octx, &frame, output_frame_index)?;
            output_frame_index += 1;
        }

        if index == n - 1 {
            break;
        }

        // --- トランジション区間: 現在のクリップの残り + 次のクリップの先頭をxfadeへ ---
        let t = transitions[index].0;
        let mut next = RawVideoReader::open(&intermediates[index + 1].to_string_lossy())?;
        let raw_fmt = current.decoder.format();
        let mut graph = build_video_transition_graph(target_width, target_height, raw_fmt, target_fps, transitions[index].1, t)?;

        let mut local_frame_index: i64 = 0;
        loop {
            let a = current.read_frame()?;
            let b = next.read_frame()?;
            let (Some((mut fa, pts_a)), Some((mut fb, pts_b))) = (a, b) else { break };
            if pts_a >= durations[index] || pts_b >= t {
                break;
            }
            fa.set_pts(Some(local_frame_index));
            fb.set_pts(Some(local_frame_index));
            graph.get("in0").unwrap().source().add(&fa).map_err(|e| media::video_error("トランジションへの投入に失敗しました", e))?;
            graph.get("in1").unwrap().source().add(&fb).map_err(|e| media::video_error("トランジションへの投入に失敗しました", e))?;
            let mut filtered = VideoFrame::empty();
            while graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
                emit(video_encoder, state.octx, &filtered, output_frame_index)?;
                output_frame_index += 1;
            }
            local_frame_index += 1;
        }
        // xfadeは入力の終端付近まで見てからでないと出力し始めないことがあるため、
        // 両入力をflush(EOF通知)した後、シンクに残っているフレームも取り出す
        // (これをしないとトランジション区間の映像が丸ごと欠落することを実機で確認した)。
        graph.get("in0").unwrap().source().flush().ok();
        graph.get("in1").unwrap().source().flush().ok();
        let mut filtered = VideoFrame::empty();
        while graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
            emit(video_encoder, state.octx, &filtered, output_frame_index)?;
            output_frame_index += 1;
        }

        current = next;
        index += 1;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_audio_chain(
    intermediates: &[PathBuf],
    durations: &[f64],
    transitions: &[(f64, &str)],
    state: &mut ChainState,
    audio_encoder: &mut encoder::Audio,
    audio_ost_index: usize,
    audio_ost_time_base: Rational,
) -> Result<(), String> {
    let sample_fmt = audio_encoder.format();
    // 映像側と同じ理由(丸めによる衝突を避ける)で、出力ptsは常にサンプル数ぶんだけ
    // 進む単調カウンタで割り当てる。
    let mut output_sample_cursor: i64 = 0;

    let emit = |audio_encoder: &mut encoder::Audio, octx: &mut format::context::Output, frame: &AudioFrame, sample_pts: i64| -> Result<(), String> {
        let mut f = frame.clone();
        f.set_pts(Some(sample_pts));
        audio_encoder.send_frame(&f).map_err(|e| media::video_error("音声エンコードに失敗しました", e))?;
        let mut encoded = ffmpeg::Packet::empty();
        while audio_encoder.receive_packet(&mut encoded).is_ok() {
            encoded.set_stream(audio_ost_index);
            encoded.rescale_ts((1, NORMALIZED_SAMPLE_RATE as i32), audio_ost_time_base);
            encoded.write_interleaved(octx).map_err(|e| media::video_error("音声パケットの書き込みに失敗しました", e))?;
        }
        Ok(())
    };

    let mut current = RawAudioReader::open(&intermediates[0].to_string_lossy())?;
    let mut index = 0usize;
    let n = intermediates.len();

    loop {
        let transition_in = if index == 0 { 0.0 } else { transitions[index - 1].0 };
        let transition_out = if index < n - 1 { transitions[index].0 } else { 0.0 };
        let plain_end = durations[index] - transition_out;

        loop {
            let Some((frame, pts)) = current.read_frame()? else { break };
            if pts < transition_in {
                continue;
            }
            if pts >= plain_end {
                break;
            }
            let n_samples = frame.samples() as i64;
            emit(audio_encoder, state.octx, &frame, output_sample_cursor)?;
            output_sample_cursor += n_samples;
        }

        if index == n - 1 {
            break;
        }

        let t = transitions[index].0;
        let mut next = RawAudioReader::open(&intermediates[index + 1].to_string_lossy())?;
        let mut graph = build_audio_transition_graph(sample_fmt, NORMALIZED_SAMPLE_RATE, t, audio_encoder.frame_size())?;

        let mut local_sample_cursor: i64 = 0;
        loop {
            let a = current.read_frame()?;
            let b = next.read_frame()?;
            let (Some((mut fa, pts_a)), Some((mut fb, pts_b))) = (a, b) else { break };
            if pts_a >= durations[index] || pts_b >= t {
                break;
            }
            fa.set_pts(Some(local_sample_cursor));
            fb.set_pts(Some(local_sample_cursor));
            let n_samples_a = fa.samples() as i64;
            graph.get("in0").unwrap().source().add(&fa).map_err(|e| media::video_error("音声トランジションへの投入に失敗しました", e))?;
            graph.get("in1").unwrap().source().add(&fb).map_err(|e| media::video_error("音声トランジションへの投入に失敗しました", e))?;
            let mut filtered = AudioFrame::empty();
            while graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
                let n_out = filtered.samples() as i64;
                emit(audio_encoder, state.octx, &filtered, output_sample_cursor)?;
                output_sample_cursor += n_out;
            }
            local_sample_cursor += n_samples_a;
        }
        graph.get("in0").unwrap().source().flush().ok();
        graph.get("in1").unwrap().source().flush().ok();
        let mut filtered = AudioFrame::empty();
        while graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
            let n_out = filtered.samples() as i64;
            emit(audio_encoder, state.octx, &filtered, output_sample_cursor)?;
            output_sample_cursor += n_out;
        }

        current = next;
        index += 1;
    }

    Ok(())
}

/// 複数クリップをトランジション付きでつなげて`output`へ書き出す。
pub fn export_sequence(
    clips: &[SequenceClipInput],
    output: &str,
    target_width: u32,
    target_height: u32,
    target_fps: f64,
    mut on_progress: impl FnMut(ExportProgress),
) -> Result<(), String> {
    if clips.is_empty() {
        return Err("シーケンスにクリップがありません".to_string());
    }

    // --- stage 1: 各クリップを正規化した中間ファイルにする ---
    let tmp_dir = std::env::temp_dir();
    let pid = std::process::id();
    let mut intermediates = Vec::new();
    let mut durations = Vec::new();

    for (i, clip) in clips.iter().enumerate() {
        let duration = clip.end - clip.start;
        if duration <= 0.0 {
            return Err(format!("{}番目のクリップの長さが不正です", i + 1));
        }
        let tmp_path = tmp_dir.join(format!("kotovideo_seq_{pid}_{i}.mp4"));
        export_normalized_clip(clip, &tmp_path.to_string_lossy(), target_width, target_height, target_fps)?;
        intermediates.push(tmp_path);
        durations.push(duration);
        on_progress(ExportProgress { processed_seconds: (i + 1) as f64 * 0.4, total_seconds: clips.len() as f64 });
    }

    let cleanup = |paths: &[PathBuf]| {
        for p in paths {
            let _ = std::fs::remove_file(p);
        }
    };

    if clips.len() == 1 {
        // 単一クリップは stage 1 で既に正規化+エフェクト+音声が完璧に完成しているため、直接出力ファイルとして保存
        if let Err(e) = std::fs::copy(&intermediates[0], output) {
            cleanup(&intermediates);
            return Err(format!("出力ファイルの保存に失敗しました: {e}"));
        }
        cleanup(&intermediates);
        on_progress(ExportProgress { processed_seconds: 1.0, total_seconds: 1.0 });
        return Ok(());
    }

    let transitions: Vec<(f64, &str)> = (0..clips.len().saturating_sub(1))
        .map(|k| {
            let requested = clips[k].transition_duration.max(crate::sequence::MIN_TRANSITION_SECONDS);
            let t = requested.min(durations[k]).min(durations[k + 1]).max(0.01);
            (t, crate::sequence::sanitize_transition_type(&clips[k].transition_type))
        })
        .collect();

    // --- stage 2: 複数クリップのクロスフェード結合 ---
    let video_tmp_path = tmp_dir.join(format!("kotovideo_stage2_v_{pid}.mp4"));
    let audio_tmp_path = tmp_dir.join(format!("kotovideo_stage2_a_{pid}.m4a"));

    // 1. 映像チェーンを video_tmp_path へ書き出し
    let video_res = (|| -> Result<(), String> {
        let mut octx = format::output(video_tmp_path.as_path()).map_err(|e| media::video_error("映像中間ファイルの作成に失敗しました", e))?;
        let global_header = octx.format().flags().contains(format::Flags::GLOBAL_HEADER);
        let codec_h264 = encoder::find(codec::Id::H264);
        let mut video_ost = octx.add_stream(codec_h264).map_err(|e| media::video_error("映像ストリームの作成に失敗しました", e))?;
        let mut venc = codec::context::Context::new_with_codec(codec_h264.ok_or_else(|| "H.264エンコーダが見つかりません".to_string())?)
            .encoder()
            .video()
            .map_err(|e| media::video_error("エンコーダの初期化に失敗しました", e))?;
        venc.set_height(target_height);
        venc.set_width(target_width);
        venc.set_format(Pixel::YUV420P);
        let frame_time_base: Rational = (1, target_fps.round() as i32).into();
        venc.set_time_base(frame_time_base);
        venc.set_frame_rate(Some((target_fps.round() as i32, 1)));
        if global_header {
            venc.set_flags(codec::Flags::GLOBAL_HEADER);
        }
        let mut vopts = Dictionary::new();
        vopts.set("preset", "veryfast");
        vopts.set("crf", "18");
        let mut video_encoder = venc.open_with(vopts).map_err(|e| media::video_error("H.264エンコーダを開けませんでした", e))?;
        video_ost.set_parameters(&video_encoder);
        let video_ost_index = video_ost.index();

        octx.write_header().map_err(|e| media::video_error("出力ヘッダの書き込みに失敗しました", e))?;
        let video_ost_time_base = octx.stream(video_ost_index).unwrap().time_base();

        let mut state = ChainState { octx: &mut octx };
        run_video_chain(
            &intermediates,
            &durations,
            &transitions,
            target_width,
            target_height,
            target_fps,
            &mut state,
            &mut video_encoder,
            video_ost_index,
            video_ost_time_base,
        )?;

        video_encoder.send_eof().ok();
        let mut encoded = ffmpeg::Packet::empty();
        while video_encoder.receive_packet(&mut encoded).is_ok() {
            encoded.set_stream(video_ost_index);
            encoded.rescale_ts(frame_time_base, video_ost_time_base);
            let _ = encoded.write_interleaved(&mut octx);
        }
        octx.write_trailer().map_err(|e| media::video_error("映像トレイラの書き込みに失敗しました", e))?;
        Ok(())
    })();

    if let Err(e) = video_res {
        let _ = std::fs::remove_file(&video_tmp_path);
        let _ = std::fs::remove_file(&audio_tmp_path);
        cleanup(&intermediates);
        return Err(e);
    }
    on_progress(ExportProgress { processed_seconds: clips.len() as f64 * 0.7, total_seconds: clips.len() as f64 });

    // 2. 音声チェーンを audio_tmp_path へ書き出し
    let audio_res = (|| -> Result<(), String> {
        let mut octx = format::output(audio_tmp_path.as_path()).map_err(|e| media::video_error("音声中間ファイルの作成に失敗しました", e))?;
        let global_header = octx.format().flags().contains(format::Flags::GLOBAL_HEADER);
        let codec_aac = encoder::find(codec::Id::AAC).ok_or_else(|| "AACエンコーダが見つかりません".to_string())?;
        let codec_audio = codec_aac.audio().map_err(|e| media::video_error("AACエンコーダの初期化に失敗しました", e))?;
        let mut audio_ost = octx.add_stream(codec_aac).map_err(|e| media::video_error("音声出力ストリームの作成に失敗しました", e))?;
        let mut aenc = codec::context::Context::new_with_codec(codec_aac)
            .encoder()
            .audio()
            .map_err(|e| media::video_error("音声エンコーダの初期化に失敗しました", e))?;
        aenc.set_rate(NORMALIZED_SAMPLE_RATE as i32);
        aenc.set_channel_layout(ChannelLayout::STEREO);
        let sample_fmt = codec_audio
            .formats()
            .ok_or_else(|| "AACエンコーダの対応フォーマットを取得できません".to_string())?
            .next()
            .ok_or_else(|| "AACエンコーダの対応フォーマットがありません".to_string())?;
        aenc.set_format(sample_fmt);
        aenc.set_time_base((1, NORMALIZED_SAMPLE_RATE as i32));
        if global_header {
            aenc.set_flags(codec::Flags::GLOBAL_HEADER);
        }
        let mut audio_encoder = aenc.open().map_err(|e| media::video_error("AACエンコーダを開けませんでした", e))?;
        audio_ost.set_parameters(&audio_encoder);
        let audio_ost_index = audio_ost.index();

        octx.write_header().map_err(|e| media::video_error("出力ヘッダの書き込みに失敗しました", e))?;
        let audio_ost_time_base = octx.stream(audio_ost_index).unwrap().time_base();

        let mut state = ChainState { octx: &mut octx };
        run_audio_chain(&intermediates, &durations, &transitions, &mut state, &mut audio_encoder, audio_ost_index, audio_ost_time_base)?;

        audio_encoder.send_eof().ok();
        let mut encoded = ffmpeg::Packet::empty();
        while audio_encoder.receive_packet(&mut encoded).is_ok() {
            encoded.set_stream(audio_ost_index);
            encoded.rescale_ts((1, NORMALIZED_SAMPLE_RATE as i32), audio_ost_time_base);
            let _ = encoded.write_interleaved(&mut octx);
        }
        octx.write_trailer().map_err(|e| media::video_error("音声トレイラの書き込みに失敗しました", e))?;
        Ok(())
    })();

    if let Err(e) = audio_res {
        let _ = std::fs::remove_file(&video_tmp_path);
        let _ = std::fs::remove_file(&audio_tmp_path);
        cleanup(&intermediates);
        return Err(e);
    }
    on_progress(ExportProgress { processed_seconds: clips.len() as f64 * 0.9, total_seconds: clips.len() as f64 });

    // 3. 映像中間ファイルと音声中間ファイルを出力 MP4 に安全に remux
    let remux_res = remux_video_and_audio(&video_tmp_path, &audio_tmp_path, output);
    let _ = std::fs::remove_file(&video_tmp_path);
    let _ = std::fs::remove_file(&audio_tmp_path);
    cleanup(&intermediates);
    remux_res?;

    on_progress(ExportProgress { processed_seconds: clips.len() as f64, total_seconds: clips.len() as f64 });
    Ok(())
}

fn remux_video_and_audio(
    video_path: &PathBuf,
    audio_path: &PathBuf,
    output_path: &str,
) -> Result<(), String> {
    let mut ictx_v = format::input(video_path.as_path()).map_err(|e| media::video_error("映像中間ファイルを開けませんでした", e))?;
    let mut ictx_a = format::input(audio_path.as_path()).map_err(|e| media::video_error("音声中間ファイルを開けませんでした", e))?;

    let in_vstream = ictx_v.streams().best(MediaType::Video).ok_or_else(|| "映像ストリームが見つかりません".to_string())?;
    let in_astream = ictx_a.streams().best(MediaType::Audio).ok_or_else(|| "音声ストリームが見つかりません".to_string())?;
    let v_idx = in_vstream.index();
    let a_idx = in_astream.index();
    let v_tb_in = in_vstream.time_base();
    let a_tb_in = in_astream.time_base();
    let v_params = in_vstream.parameters();
    let a_params = in_astream.parameters();

    let mut octx = format::output(output_path).map_err(|e| media::video_error("出力ファイルを作成できませんでした", e))?;

    let mut out_vstream = octx.add_stream(encoder::find(codec::Id::H264)).map_err(|e| media::video_error("映像ストリームの作成に失敗しました", e))?;
    out_vstream.set_parameters(v_params);
    let out_v_idx = out_vstream.index();

    let mut out_astream = octx.add_stream(encoder::find(codec::Id::AAC)).map_err(|e| media::video_error("音声ストリームの作成に失敗しました", e))?;
    out_astream.set_parameters(a_params);
    let out_a_idx = out_astream.index();

    octx.write_header().map_err(|e| media::video_error("ヘッダの書き込みに失敗しました", e))?;
    let out_v_tb = octx.stream(out_v_idx).unwrap().time_base();
    let out_a_tb = octx.stream(out_a_idx).unwrap().time_base();

    let mut next_v_pkt: Option<ffmpeg::Packet> = None;
    let mut next_a_pkt: Option<ffmpeg::Packet> = None;

    loop {
        if next_v_pkt.is_none() {
            while let Some((s, p)) = ictx_v.packets().next() {
                if s.index() == v_idx {
                    next_v_pkt = Some(p);
                    break;
                }
            }
        }
        if next_a_pkt.is_none() {
            while let Some((s, p)) = ictx_a.packets().next() {
                if s.index() == a_idx {
                    next_a_pkt = Some(p);
                    break;
                }
            }
        }

        let pts_v = next_v_pkt.as_ref().map(|p| p.pts().unwrap_or(0) as f64 * (v_tb_in.numerator() as f64 / v_tb_in.denominator() as f64));
        let pts_a = next_a_pkt.as_ref().map(|p| p.pts().unwrap_or(0) as f64 * (a_tb_in.numerator() as f64 / a_tb_in.denominator() as f64));

        match (pts_v, pts_a) {
            (Some(pv), Some(pa)) => {
                if pv <= pa {
                    let mut p = next_v_pkt.take().unwrap();
                    p.set_stream(out_v_idx);
                    p.rescale_ts(v_tb_in, out_v_tb);
                    let _ = p.write_interleaved(&mut octx);
                } else {
                    let mut p = next_a_pkt.take().unwrap();
                    p.set_stream(out_a_idx);
                    p.rescale_ts(a_tb_in, out_a_tb);
                    let _ = p.write_interleaved(&mut octx);
                }
            }
            (Some(_), None) => {
                let mut p = next_v_pkt.take().unwrap();
                p.set_stream(out_v_idx);
                p.rescale_ts(v_tb_in, out_v_tb);
                let _ = p.write_interleaved(&mut octx);
            }
            (None, Some(_)) => {
                let mut p = next_a_pkt.take().unwrap();
                p.set_stream(out_a_idx);
                p.rescale_ts(a_tb_in, out_a_tb);
                let _ = p.write_interleaved(&mut octx);
            }
            (None, None) => break,
        }
    }

    octx.write_trailer().map_err(|e| media::video_error("トレイラの書き込みに失敗しました", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_filter_spec_without_regions_is_a_plain_scale_chain() {
        let spec = normalize_filter_spec(&[], 0.0, 30.0, 640, 360, 30.0).unwrap();
        assert!(spec.starts_with("[0:v]scale=640:360"));
        assert!(spec.ends_with("[out]"));
    }

    #[test]
    fn normalize_filter_spec_with_regions_chains_after_effect_filter() {
        let region = EffectRegion {
            x: 0,
            y: 0,
            width: 50,
            height: 50,
            effect: "blur".to_string(),
            intensity: 10.0,
            ..Default::default()
        };
        let spec = normalize_filter_spec(&[region], 1.0, 30.0, 640, 360, 30.0).unwrap();
        assert!(spec.contains("gblur="));
        assert!(spec.contains("[eff]scale=640:360"));
    }

    fn clip(input: &str, start: f64, end: f64) -> SequenceClipInput {
        SequenceClipInput {
            input: input.to_string(),
            start,
            end,
            has_audio: true,
            is_image: false,
            fps: 30.0,
            effect_regions: Vec::new(),
            transition_duration: 1.0,
            transition_type: "fade".to_string(),
            fade_in: 0.0,
            fade_out: 0.0,
        }
    }

    #[test]
    #[ignore]
    fn exports_two_clips_with_a_crossfade() {
        let clips = vec![
            clip(&crate::media::tests::sample("testsrc.mp4"), 0.0, 3.0),
            clip(&crate::media::tests::sample("smpte-bars.mp4"), 0.0, 3.0),
        ];
        let out = std::env::temp_dir().join("kotovideo_native_seq_test.mp4");
        let out_str = out.to_string_lossy().to_string();
        let mut last = 0.0;
        export_sequence(&clips, &out_str, 640, 360, 30.0, |p| {
            last = p.processed_seconds;
            println!("progress {}/{}", p.processed_seconds, p.total_seconds);
        })
        .unwrap();
        assert!(last > 0.0);

        let meta = std::fs::metadata(&out).unwrap();
        assert!(meta.len() > 1000, "output too small: {} bytes", meta.len());

        let info = crate::probe::probe_video(&out_str).unwrap();
        println!("{info:?}");
        // 総尺 = 3 + 3 - 1(トランジション重複分) = 5秒
        assert!((info.duration - 5.0).abs() < 0.3, "duration off: {}", info.duration);
        assert!(info.has_audio);

        // クロスフェードが実際に両クリップを混ぜていることを、目視ではなく画素値の比較で
        // 確認する: トランジション中間(t=2.5, [2.0,3.0)秒の窓の中央)のフレームは、
        // クリップ0だけの区間(t=1.0)ともクリップ1だけの区間(t=4.0)とも一致しないはず
        // (実際にvcpkg版FFmpegで実行し、目視でも正しくディゾルブしていることを確認済み)。
        let frame_at = |t: f64| {
            let mut reader = crate::media::FrameDecoder::open(&out_str).unwrap();
            reader.seek_and_read(t).unwrap().unwrap().rgba
        };
        let only_clip0 = frame_at(1.0);
        let mid_transition = frame_at(2.5);
        let only_clip1 = frame_at(4.0);
        assert_ne!(mid_transition, only_clip0, "トランジション中間がクリップ0そのままに見える(混ざっていない)");
        assert_ne!(mid_transition, only_clip1, "トランジション中間がクリップ1そのままに見える(混ざっていない)");

        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn exports_image_clip_as_normalized_video() {
        let temp_dir = std::env::temp_dir();
        let img_path = temp_dir.join("kotovideo_test_img.png");
        let mp4_path = temp_dir.join("kotovideo_test_img_out.mp4");

        // 64x64 のテスト用 PNG 画像を作成
        let img = image::RgbaImage::from_fn(64, 64, |x, y| {
            if (x + y) % 16 < 8 {
                image::Rgba([255, 100, 50, 255])
            } else {
                image::Rgba([50, 150, 255, 255])
            }
        });
        img.save(&img_path).unwrap();

        let mut clip_input = clip(&img_path.to_string_lossy(), 0.0, 2.0);
        clip_input.is_image = true;
        clip_input.effect_regions.push(EffectRegion {
            x: 10,
            y: 10,
            width: 30,
            height: 30,
            effect: "blur".to_string(),
            intensity: 20.0,
            ..Default::default()
        });

        let mp4_str = mp4_path.to_string_lossy().to_string();
        export_normalized_clip(&clip_input, &mp4_str, 640, 360, 30.0).unwrap();

        let info = crate::probe::probe_video(&mp4_str).unwrap();
        assert!((info.duration - 2.0).abs() < 0.2, "duration off: {}", info.duration);
        assert_eq!(info.width, 640);
        assert_eq!(info.height, 360);
        assert!(info.has_audio);

        let _ = std::fs::remove_file(&img_path);
        let _ = std::fs::remove_file(&mp4_path);
    }
}
