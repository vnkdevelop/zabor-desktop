function rgbaView(buffer: ArrayBuffer) {
  return new Uint8ClampedArray(buffer, 32);
}

export interface ProbeFrame {
  generation: number;
  stream: number;
  sequence: number;
  width: number;
  height: number;
  rgba: ReturnType<typeof rgbaView>;
}

export function decodeProbeFrame(buffer: ArrayBuffer, generation: number, stream: number): ProbeFrame {
  if (!Number.isInteger(generation) || generation <= 0 || generation > 0xffffffff || !Number.isInteger(stream) || stream < 0 || stream > 2) throw new Error('invalid-probe-context');
  if (!(buffer instanceof ArrayBuffer) || buffer.byteLength < 32) throw new Error('invalid-probe-frame');
  const header = new DataView(buffer);
  if (header.getUint32(0, true) !== 0x4652425a || header.getUint32(4, true) !== 1 || header.getUint32(28, true) !== 32) {
    throw new Error('invalid-probe-header');
  }
  const width = header.getUint32(20, true);
  const height = header.getUint32(24, true);
  if (header.getUint32(8, true) !== generation || header.getUint32(12, true) !== stream || stream > 2) {
    throw new Error('stale-probe-frame');
  }
  if (width === 0 || height === 0 || width > 1920 || height > 1080 || header.getUint32(16, true) === 0 || buffer.byteLength !== 32 + width * height * 4) {
    throw new Error('invalid-probe-pixels');
  }
  return { generation, stream, sequence: header.getUint32(16, true), width, height, rgba: rgbaView(buffer) };
}
