use base64::Engine;
use image::codecs::gif::{GifDecoder, GifEncoder, Repeat};
use image::imageops::{resize, FilterType};
use image::{AnimationDecoder, Delay, Frame, ImageDecoder};
use std::io::Cursor;

pub const MAX_GIF_DIM: u32 = 128;
pub const MAX_GIF_FRAMES: usize = 40;
pub const MAX_AVATAR_BASE64_LEN: usize = 1_500_000;
const TARGET_GIF_DATA_URL_LEN: usize = 900_000;
const MAX_SOURCE_DATA_URL_LEN: usize = 12_000_000;
const MAX_SOURCE_DIM: u32 = 4096;
const MAX_SOURCE_FRAMES: usize = 600;
const GIF_PREFIX: &str = "data:image/gif;base64,";

pub fn compress_gif_data_url(data_url: &str) -> Result<String, &'static str> {
    if data_url.len() > MAX_SOURCE_DATA_URL_LEN {
        return Err("avatar-too-large");
    }
    let encoded = data_url
        .strip_prefix(GIF_PREFIX)
        .ok_or("avatar-invalid-gif")?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|_| "avatar-invalid-gif")?;

    let mut decoder = GifDecoder::new(Cursor::new(&raw)).map_err(|_| "avatar-invalid-gif")?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_DIM);
    limits.max_image_height = Some(MAX_SOURCE_DIM);
    limits.max_alloc = Some(128 * 1024 * 1024);
    decoder
        .set_limits(limits)
        .map_err(|_| "avatar-invalid-gif")?;

    let (orig_w, orig_h) = decoder.dimensions();
    if orig_w == 0 || orig_h == 0 || orig_w > MAX_SOURCE_DIM || orig_h > MAX_SOURCE_DIM {
        return Err("avatar-invalid-gif");
    }

    let mut frames = Vec::new();
    for item in decoder.into_frames() {
        if frames.len() >= MAX_SOURCE_FRAMES {
            break;
        }
        let frame = item.map_err(|_| "avatar-invalid-gif")?;
        frames.push(frame);
    }
    if frames.is_empty() {
        return Err("avatar-invalid-gif");
    }

    let max_side = orig_w.max(orig_h);
    if max_side <= MAX_GIF_DIM
        && frames.len() <= MAX_GIF_FRAMES
        && data_url.len() <= MAX_AVATAR_BASE64_LEN
    {
        return Ok(data_url.to_owned());
    }

    let plans: &[(u32, usize, i32)] = &[
        (MAX_GIF_DIM, MAX_GIF_FRAMES, 10),
        (MAX_GIF_DIM, MAX_GIF_FRAMES, 20),
        (112, 36, 20),
        (96, 32, 20),
        (80, 24, 25),
        (64, 20, 30),
    ];

    let mut best: Option<String> = None;
    for &(cap_dim, cap_frames, speed) in plans {
        let out_bytes = encode_plan(&frames, orig_w, orig_h, cap_dim, cap_frames, speed)?;
        let out_url = format!(
            "{GIF_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(&out_bytes)
        );
        let len = out_url.len();
        best = Some(out_url);
        if len <= TARGET_GIF_DATA_URL_LEN {
            return Ok(best.unwrap());
        }
    }

    match best {
        Some(url) if url.len() <= MAX_AVATAR_BASE64_LEN => Ok(url),
        _ => Err("avatar-too-large"),
    }
}

fn encode_plan(
    frames: &[Frame],
    orig_w: u32,
    orig_h: u32,
    cap_dim: u32,
    cap_frames: usize,
    speed: i32,
) -> Result<Vec<u8>, &'static str> {
    let max_side = orig_w.max(orig_h);
    let (new_w, new_h) = if max_side <= cap_dim {
        (orig_w, orig_h)
    } else {
        let scale = cap_dim as f64 / max_side as f64;
        (
            ((orig_w as f64 * scale).round() as u32).max(1),
            ((orig_h as f64 * scale).round() as u32).max(1),
        )
    };

    let selected = select_frames(frames, cap_frames);
    let mut out = Vec::new();
    {
        let mut encoder = GifEncoder::new_with_speed(&mut out, speed);
        encoder
            .set_repeat(Repeat::Infinite)
            .map_err(|_| "avatar-compress-failed")?;
        for (index, delay_ms) in selected {
            let buffer = frames[index].buffer();
            let pixels = if buffer.width() == new_w && buffer.height() == new_h {
                buffer.clone()
            } else {
                resize(buffer, new_w, new_h, FilterType::Lanczos3)
            };
            let frame = Frame::from_parts(pixels, 0, 0, Delay::from_numer_denom_ms(delay_ms, 1));
            encoder
                .encode_frame(frame)
                .map_err(|_| "avatar-compress-failed")?;
        }
    }
    Ok(out)
}

fn frame_delay_ms(frame: &Frame) -> u32 {
    let (numer, denom) = frame.delay().numer_denom_ms();
    if denom == 0 {
        return 80;
    }
    let ms = numer / denom;
    if ms == 0 {
        80
    } else {
        ms
    }
}

fn select_frames(frames: &[Frame], max_frames: usize) -> Vec<(usize, u32)> {
    let total = frames.len();
    if total <= max_frames {
        return frames
            .iter()
            .enumerate()
            .map(|(idx, frame)| (idx, frame_delay_ms(frame).clamp(20, 2000)))
            .collect();
    }
    let mut result = Vec::with_capacity(max_frames);
    for slot in 0..max_frames {
        let start = slot * total / max_frames;
        let end = ((slot + 1) * total / max_frames).max(start + 1).min(total);
        let delay: u32 = frames[start..end]
            .iter()
            .map(frame_delay_ms)
            .fold(0u32, u32::saturating_add)
            .clamp(20, 2000);
        result.push((start, delay));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbaImage;

    fn make_gif_data_url(width: u32, height: u32, count: usize) -> String {
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new_with_speed(&mut bytes, 10);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for i in 0..count {
                let mut img = RgbaImage::new(width, height);
                for (x, y, px) in img.enumerate_pixels_mut() {
                    *px = image::Rgba([
                        ((x + i as u32 * 7) % 256) as u8,
                        ((y + i as u32 * 11) % 256) as u8,
                        ((x ^ y) % 256) as u8,
                        255,
                    ]);
                }
                encoder
                    .encode_frame(Frame::from_parts(
                        img,
                        0,
                        0,
                        Delay::from_numer_denom_ms(50, 1),
                    ))
                    .unwrap();
            }
        }
        format!(
            "{GIF_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        )
    }

    #[test]
    fn small_gif_is_preserved_without_upscaling() {
        let small = make_gif_data_url(64, 48, 5);
        let result = compress_gif_data_url(&small).unwrap();
        assert_eq!(result, small);
    }

    #[test]
    fn large_gif_is_downscaled_to_128_and_capped_at_40_frames() {
        let large = make_gif_data_url(256, 192, 60);
        let result = compress_gif_data_url(&large).unwrap();
        assert!(result.len() <= MAX_AVATAR_BASE64_LEN);
        let encoded = result.strip_prefix(GIF_PREFIX).unwrap();
        let raw = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        let decoder = GifDecoder::new(Cursor::new(&raw)).unwrap();
        let (w, h) = decoder.dimensions();
        assert!(w <= MAX_GIF_DIM && h <= MAX_GIF_DIM);
        assert_eq!(w, 128);
        assert_eq!(h, 96);
        let out_frames = decoder.into_frames().collect_frames().unwrap();
        assert!(out_frames.len() <= MAX_GIF_FRAMES);
        assert_eq!(out_frames.len(), 40);
    }
}
