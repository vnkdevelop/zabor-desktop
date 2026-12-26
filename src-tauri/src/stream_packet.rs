use crate::stream_contract::{Context, Error, Source, MAX_STREAMS};
use zabor_native::video::DecodedVideo;

pub const HEADER_BYTES: usize = 64;

pub fn encode(
    context: &Context,
    source: &Source,
    sequence: u32,
    mut frame: DecodedVideo,
) -> Result<Vec<u8>, Error> {
    let generation = source
        .native_generation
        .parse::<u64>()
        .map_err(|_| Error::Invalid)?;
    let epoch = source
        .source_epoch
        .as_ref()
        .map(|value| value.parse::<u64>())
        .transpose()
        .map_err(|_| Error::Invalid)?;
    if !context.valid()
        || usize::from(source.slot) >= MAX_STREAMS
        || source.source_generation == 0
        || sequence == 0
        || frame.width == 0
        || frame.height == 0
        || frame.width > 1920
        || frame.height > 1080
    {
        return Err(Error::Invalid);
    }
    let width = frame.width;
    let height = frame.height;
    let (mut bytes, version, format_code) = if let Some(packet) = frame.i420_packet {
        if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(Error::Invalid);
        }
        let y_len = width as usize * height as usize;
        let uv_len = (width as usize / 2) * (height as usize / 2);
        if packet.len() != HEADER_BYTES + y_len + uv_len * 2 {
            return Err(Error::Invalid);
        }
        (packet, 2, 1)
    } else {
        if frame.rgba.len() != width as usize * height as usize * 4 {
            return Err(Error::Invalid);
        }
        let length = frame.rgba.len();
        frame
            .rgba
            .try_reserve_exact(HEADER_BYTES)
            .map_err(|_| Error::Unavailable)?;
        frame.rgba.resize(length + HEADER_BYTES, 0);
        frame.rgba.copy_within(0..length, HEADER_BYTES);
        (frame.rgba, 1, 0)
    };
    let fields = [
        0x4653425a,
        version,
        HEADER_BYTES as u32,
        context.account_generation,
        context.view_generation,
        u32::from(source.slot),
        source.source_generation,
        sequence,
        width,
        height,
        generation as u32,
        (generation >> 32) as u32,
        epoch.unwrap_or_default() as u32,
        (epoch.unwrap_or_default() >> 32) as u32,
        u32::from(epoch.is_some()),
        format_code,
    ];
    for (bytes, value) in bytes[..HEADER_BYTES].as_chunks_mut::<4>().0.iter_mut().zip(fields) {
        bytes.copy_from_slice(&value.to_le_bytes());
    }
    Ok(bytes)
}
