use zabor_native::video::DecodedVideo;

pub struct FramePacket {
    pub generation: u32,
    pub stream: u8,
    pub sequence: u32,
    pub maximum_width: u32,
    pub maximum_height: u32,
}

impl FramePacket {
    pub fn encode(self, mut frame: DecodedVideo) -> Result<Vec<u8>, &'static str> {
        if self.generation == 0 || self.stream > 2 || self.sequence == 0 {
            return Err("invalid-frame-context");
        }
        if self.maximum_width == 0
            || self.maximum_height == 0
            || self.maximum_width > 1920
            || self.maximum_height > 1080
            || frame.width == 0
            || frame.height == 0
            || frame.width > self.maximum_width
            || frame.height > self.maximum_height
            || frame.rgba.len() != frame.width as usize * frame.height as usize * 4
        {
            return Err("invalid-frame-pixels");
        }
        let length = frame.rgba.len();
        frame.rgba.reserve_exact(32);
        frame.rgba.resize(length + 32, 0);
        frame.rgba.copy_within(0..length, 32);
        let fields = [
            0x4652425a,
            1,
            self.generation,
            u32::from(self.stream),
            self.sequence,
            frame.width,
            frame.height,
            32,
        ];
        for (bytes, value) in frame.rgba[..32]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(fields)
        {
            *bytes = value.to_le_bytes();
        }
        Ok(frame.rgba)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
    use zabor_native::video::decode_frame;

    fn pixels(width: u32, height: u32) -> DecodedVideo {
        decode_frame(VideoFrame::new(
            VideoRotation::VideoRotation0,
            Box::new(I420Buffer::new_black(width, height)),
        ))
        .unwrap()
    }

    fn packet() -> FramePacket {
        FramePacket {
            generation: 9,
            stream: 2,
            sequence: 11,
            maximum_width: 1280,
            maximum_height: 720,
        }
    }

    #[test]
    fn adaptive_native_frames_use_the_same_bounded_binary_header() {
        for (width, height) in [(576, 356), (1028, 644), (1280, 720), (1, 1)] {
            let bytes = packet().encode(pixels(width, height)).unwrap();
            let fields: Vec<_> = bytes[..32]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| u32::from_le_bytes(*bytes))
                .collect();
            assert_eq!(fields, [0x4652425a, 1, 9, 2, 11, width, height, 32]);
            assert_eq!(bytes.len(), 32 + width as usize * height as usize * 4);
            assert_eq!(bytes[35], 255);
        }
    }

    #[test]
    fn pixels_and_context_must_fit_the_admitted_allocation_bounds() {
        assert!(packet().encode(pixels(1281, 720)).is_err());
        assert!(packet().encode(pixels(1280, 721)).is_err());
        let mut truncated = pixels(16, 16);
        truncated.rgba.pop();
        assert!(packet().encode(truncated).is_err());
        for invalid in [
            FramePacket {
                generation: 0,
                ..packet()
            },
            FramePacket {
                stream: 3,
                ..packet()
            },
            FramePacket {
                sequence: 0,
                ..packet()
            },
            FramePacket {
                maximum_width: 1921,
                ..packet()
            },
            FramePacket {
                maximum_height: 1081,
                ..packet()
            },
            FramePacket {
                maximum_height: 0,
                ..packet()
            },
        ] {
            assert!(invalid.encode(pixels(16, 16)).is_err());
        }
    }
}
