use crate::frame_packet::FramePacket;
use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use serde::{Deserialize, Serialize};
use zabor_native::video::decode_frame;

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoRequest {
    pub generation: u32,
    pub stream: u8,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoContext {
    pub generation: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Default)]
pub struct VideoProbe {
    generation: u32,
    active: Option<VideoContext>,
    sequence: [u32; 3],
}

impl VideoProbe {
    pub fn frames_delivered(&self) -> u64 {
        self.sequence
            .iter()
            .map(|sequence| u64::from(*sequence))
            .sum()
    }

    pub fn start(&mut self, width: u32, height: u32) -> Result<VideoContext, &'static str> {
        if !matches!((width, height), (640, 360) | (1280, 720) | (1920, 1080)) {
            return Err("invalid-video-size");
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or("video-epoch-exhausted")?;
        let context = VideoContext {
            generation: self.generation,
            width,
            height,
        };
        self.active = Some(context);
        self.sequence = [0; 3];
        Ok(context)
    }

    pub fn stop(&mut self, generation: u32) -> Result<(), &'static str> {
        if self
            .active
            .is_none_or(|active| active.generation != generation)
        {
            return Err("stale-video-context");
        }
        self.active = None;
        Ok(())
    }

    pub fn frame(&mut self, request: VideoRequest) -> Result<Vec<u8>, &'static str> {
        let context = self.active.ok_or("stale-video-context")?;
        if request.generation != context.generation {
            return Err("stale-video-context");
        }
        let sequence = self
            .sequence
            .get_mut(usize::from(request.stream))
            .ok_or("invalid-stream")?;
        *sequence = sequence.checked_add(1).ok_or("video-sequence-exhausted")?;
        let mut source = I420Buffer::new_black(context.width, context.height);
        let (y, _, _) = source.data_mut();
        y.fill(32 + ((*sequence % 160 + u32::from(request.stream) * 40) % 160) as u8);
        let frame = decode_frame(VideoFrame::new(
            VideoRotation::VideoRotation0,
            Box::new(source),
        ))
        .map_err(|_| "native-video-decode-failed")?;
        FramePacket {
            generation: request.generation,
            stream: request.stream,
            sequence: *sequence,
            maximum_width: context.width,
            maximum_height: context.height,
        }
        .encode(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(generation: u32, stream: u8) -> VideoRequest {
        VideoRequest { generation, stream }
    }

    #[test]
    fn native_i420_decoder_is_delivered_as_versioned_rgba_not_an_encoded_image() {
        let mut probe = VideoProbe::default();
        let context = probe.start(640, 360).unwrap();
        let bytes = probe.frame(request(context.generation, 2)).unwrap();
        assert_eq!(probe.frames_delivered(), 1);
        assert_eq!(&bytes[..4], b"ZBRF");
        let fields: Vec<_> = bytes[4..32]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| u32::from_le_bytes(*chunk))
            .collect();
        assert_eq!(fields, [1, context.generation, 2, 1, 640, 360, 32]);
        assert_eq!(bytes.len(), 32 + 640 * 360 * 4);
        assert_eq!(bytes[35], 255);
        assert_ne!(bytes[32], 0);
    }

    #[test]
    fn stop_restart_and_invalid_stream_never_read_or_stop_a_replacement() {
        let mut probe = VideoProbe::default();
        let first = probe.start(640, 360).unwrap();
        let second = probe.start(1280, 720).unwrap();
        assert!(probe.frame(request(first.generation, 0)).is_err());
        assert!(probe.stop(first.generation).is_err());
        assert!(probe.frame(request(second.generation, 3)).is_err());
        assert!(probe.frame(request(second.generation, 0)).is_ok());
        probe.stop(second.generation).unwrap();
        assert!(probe.frame(request(second.generation, 0)).is_err());
        assert!(probe.start(8192, 8192).is_err());
    }

    #[test]
    fn exhaustion_cannot_reauthorize_an_old_context() {
        let mut probe = VideoProbe {
            generation: u32::MAX,
            ..VideoProbe::default()
        };
        assert!(probe.start(640, 360).is_err());
        assert!(probe.frame(request(u32::MAX, 0)).is_err());
    }
}
