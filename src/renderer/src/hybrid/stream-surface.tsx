import { useEffect, useRef, useSyncExternalStore } from 'react';
import { currentStreamSession, subscribeStreamAdapter } from './stream-adapter';
import type { StreamFrame } from './stream-contract';

const VERTEX_SHADER = `
attribute vec2 a_pos;
varying vec2 v_uv;
void main() {
  v_uv = vec2(a_pos.x * 0.5 + 0.5, 0.5 - a_pos.y * 0.5);
  gl_Position = vec4(a_pos, 0.0, 1.0);
}
`;

const FRAGMENT_SHADER_RGBA = `
precision mediump float;
varying vec2 v_uv;
uniform sampler2D u_tex;
void main() {
  gl_FragColor = texture2D(u_tex, v_uv);
}
`;

const FRAGMENT_SHADER_I420 = `
precision mediump float;
varying vec2 v_uv;
uniform sampler2D u_y;
uniform sampler2D u_u;
uniform sampler2D u_v;
void main() {
  float y = (texture2D(u_y, v_uv).r - 0.0627451) * 1.16438356;
  float u = texture2D(u_u, v_uv).r - 0.50196078;
  float v = texture2D(u_v, v_uv).r - 0.50196078;
  vec3 rgb = vec3(
    y + 1.59602679 * v,
    y - 0.39176229 * u - 0.81296765 * v,
    y + 2.01723214 * u
  );
  gl_FragColor = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
`;

interface GlPipeline {
  gl: WebGLRenderingContext;
  vertexShader: WebGLShader;
  rgbaProgram: WebGLProgram;
  rgbaFragShader: WebGLShader;
  i420Program: WebGLProgram;
  i420FragShader: WebGLShader;
  buffer: WebGLBuffer;
  rgbaTex: WebGLTexture;
  yTex: WebGLTexture;
  uTex: WebGLTexture;
  vTex: WebGLTexture;
  activeFormat: 'rgba' | 'i420' | null;
  texWidth: number;
  texHeight: number;
  unpackAlignment: number;
}

function createGlPipeline(canvas: HTMLCanvasElement): GlPipeline | null {
  const options = {
    alpha: false,
    antialias: false,
    depth: false,
    stencil: false,
    preserveDrawingBuffer: false,
    powerPreference: 'high-performance'
  };
  const gl = canvas.getContext('webgl', options) as WebGLRenderingContext | null;
  if (!gl || typeof gl.createShader !== 'function') return null;
  const compile = (type: number, source: string): WebGLShader | null => {
    const shader = gl.createShader(type);
    if (!shader) return null;
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
      gl.deleteShader(shader);
      return null;
    }
    return shader;
  };
  const linkProgram = (vs: WebGLShader, fs: WebGLShader): WebGLProgram | null => {
    const prog = gl.createProgram();
    if (!prog) return null;
    gl.attachShader(prog, vs);
    gl.attachShader(prog, fs);
    gl.bindAttribLocation(prog, 0, 'a_pos');
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
      gl.deleteProgram(prog);
      return null;
    }
    return prog;
  };
  const initTexture = (unit: number): WebGLTexture | null => {
    const tex = gl.createTexture();
    if (!tex) return null;
    gl.activeTexture(gl.TEXTURE0 + unit);
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    return tex;
  };

  const vertexShader = compile(gl.VERTEX_SHADER, VERTEX_SHADER);
  const rgbaFragShader = compile(gl.FRAGMENT_SHADER, FRAGMENT_SHADER_RGBA);
  const i420FragShader = compile(gl.FRAGMENT_SHADER, FRAGMENT_SHADER_I420);
  if (!vertexShader || !rgbaFragShader || !i420FragShader) {
    if (vertexShader) gl.deleteShader(vertexShader);
    if (rgbaFragShader) gl.deleteShader(rgbaFragShader);
    if (i420FragShader) gl.deleteShader(i420FragShader);
    return null;
  }
  const rgbaProgram = linkProgram(vertexShader, rgbaFragShader);
  const i420Program = linkProgram(vertexShader, i420FragShader);
  const buffer = gl.createBuffer();
  const rgbaTex = initTexture(0);
  const yTex = initTexture(0);
  const uTex = initTexture(1);
  const vTex = initTexture(2);
  if (!rgbaProgram || !i420Program || !buffer || !rgbaTex || !yTex || !uTex || !vTex) {
    if (rgbaTex) gl.deleteTexture(rgbaTex);
    if (yTex) gl.deleteTexture(yTex);
    if (uTex) gl.deleteTexture(uTex);
    if (vTex) gl.deleteTexture(vTex);
    if (buffer) gl.deleteBuffer(buffer);
    if (rgbaProgram) gl.deleteProgram(rgbaProgram);
    if (i420Program) gl.deleteProgram(i420Program);
    gl.deleteShader(vertexShader);
    gl.deleteShader(rgbaFragShader);
    gl.deleteShader(i420FragShader);
    return null;
  }

  gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);

  gl.useProgram(rgbaProgram);
  gl.uniform1i(gl.getUniformLocation(rgbaProgram, 'u_tex'), 0);

  gl.useProgram(i420Program);
  gl.uniform1i(gl.getUniformLocation(i420Program, 'u_y'), 0);
  gl.uniform1i(gl.getUniformLocation(i420Program, 'u_u'), 1);
  gl.uniform1i(gl.getUniformLocation(i420Program, 'u_v'), 2);

  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 4);

  return {
    gl,
    vertexShader,
    rgbaProgram,
    rgbaFragShader,
    i420Program,
    i420FragShader,
    buffer,
    rgbaTex,
    yTex,
    uTex,
    vTex,
    activeFormat: null,
    texWidth: 0,
    texHeight: 0,
    unpackAlignment: 4
  };
}

function uploadPlane(
  gl: WebGLRenderingContext,
  unit: number,
  texture: WebGLTexture,
  width: number,
  height: number,
  data: ArrayBufferView,
  reallocate: boolean
): void {
  gl.activeTexture(gl.TEXTURE0 + unit);
  gl.bindTexture(gl.TEXTURE_2D, texture);
  if (reallocate) {
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.LUMINANCE, width, height, 0, gl.LUMINANCE, gl.UNSIGNED_BYTE, data);
  } else {
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, width, height, gl.LUMINANCE, gl.UNSIGNED_BYTE, data);
  }
}

export function NativeStreamSurface({ userId, thumbnail = false, onReady, onRatioChange }: {
  userId: string;
  thumbnail?: boolean;
  onReady: (ready: boolean) => void;
  onRatioChange?: (ratio: number) => void;
}) {
  const session = useSyncExternalStore(subscribeStreamAdapter, () => currentStreamSession()?.state() ? currentStreamSession() : null, () => null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const callbacks = useRef({ onReady, onRatioChange });
  callbacks.current = { onReady, onRatioChange };
  useEffect(() => {
    let active = true;
    let ready = false;
    let ratio: number | null = null;
    let pipeline: GlPipeline | null = null;
    let context2d: CanvasRenderingContext2D | null = null;
    let fallbackImage: ImageData | null = null;
    const ensureRenderer = (canvas: HTMLCanvasElement) => {
      if (!pipeline && !context2d) {
        pipeline = createGlPipeline(canvas);
        if (!pipeline) {
          context2d = canvas.getContext('2d', { alpha: false } as CanvasRenderingContext2DSettings);
        }
      }
      if (!pipeline && !context2d) throw new Error('native-stream-canvas-unavailable');
    };
    const clear = () => {
      const canvas = canvasRef.current;
      if (canvas) {
        canvas.width = 1;
        canvas.height = 1;
        if (pipeline) {
          pipeline.gl.viewport(0, 0, 1, 1);
          pipeline.gl.clearColor(0, 0, 0, 1);
          pipeline.gl.clear(pipeline.gl.COLOR_BUFFER_BIT);
          pipeline.texWidth = 0;
          pipeline.texHeight = 0;
          pipeline.activeFormat = null;
        } else {
          context2d?.clearRect(0, 0, 1, 1);
        }
      }
      if (ready) callbacks.current.onReady(false);
      ready = false;
      ratio = null;
    };
    const renderFrame = (frame: StreamFrame) => {
      if (!active) return;
      const canvas = canvasRef.current;
      if (!canvas) return;
      ensureRenderer(canvas);
      if (pipeline && typeof pipeline.gl.isContextLost === 'function' && pipeline.gl.isContextLost()) {
        pipeline = null;
        ensureRenderer(canvas);
      }
      if (canvas.width !== frame.width) canvas.width = frame.width;
      if (canvas.height !== frame.height) canvas.height = frame.height;
      if (pipeline) {
        const { gl } = pipeline;
        gl.viewport(0, 0, frame.width, frame.height);
        const reallocate = pipeline.activeFormat !== frame.format || pipeline.texWidth !== frame.width || pipeline.texHeight !== frame.height;
        if (frame.format === 'i420' && frame.y && frame.u && frame.v) {
          if (pipeline.unpackAlignment !== 1) {
            gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
            pipeline.unpackAlignment = 1;
          }
          if (pipeline.activeFormat !== 'i420') {
            gl.useProgram(pipeline.i420Program);
          }
          const cw = frame.width >> 1;
          const ch = frame.height >> 1;
          uploadPlane(gl, 0, pipeline.yTex, frame.width, frame.height, frame.y, reallocate);
          uploadPlane(gl, 1, pipeline.uTex, cw, ch, frame.u, reallocate);
          uploadPlane(gl, 2, pipeline.vTex, cw, ch, frame.v, reallocate);
        } else if (frame.rgba) {
          if (pipeline.unpackAlignment !== 4) {
            gl.pixelStorei(gl.UNPACK_ALIGNMENT, 4);
            pipeline.unpackAlignment = 4;
          }
          if (pipeline.activeFormat !== 'rgba') {
            gl.useProgram(pipeline.rgbaProgram);
          }
          gl.activeTexture(gl.TEXTURE0);
          gl.bindTexture(gl.TEXTURE_2D, pipeline.rgbaTex);
          if (reallocate) {
            gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, frame.width, frame.height, 0, gl.RGBA, gl.UNSIGNED_BYTE, frame.rgba);
          } else {
            gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, frame.width, frame.height, gl.RGBA, gl.UNSIGNED_BYTE, frame.rgba);
          }
        } else {
          return;
        }
        pipeline.activeFormat = frame.format;
        pipeline.texWidth = frame.width;
        pipeline.texHeight = frame.height;
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      } else if (frame.format === 'rgba' && frame.rgba) {
        context2d!.putImageData(new ImageData(frame.rgba, frame.width, frame.height), 0, 0);
      } else if (frame.format === 'i420' && frame.y && frame.u && frame.v) {
        if (!fallbackImage || fallbackImage.width !== frame.width || fallbackImage.height !== frame.height) {
          fallbackImage = new ImageData(frame.width, frame.height);
        }
        const out = fallbackImage.data;
        const w = frame.width;
        const h = frame.height;
        const cw = w >> 1;
        const { y, u, v } = frame;
        for (let row = 0; row < h; row++) {
          const yRow = row * w;
          const uvRow = (row >> 1) * cw;
          for (let col = 0; col < w; col++) {
            const uvIdx = uvRow + (col >> 1);
            const yVal = (y[yRow + col] - 16) * 298;
            const uVal = u[uvIdx] - 128;
            const vVal = v[uvIdx] - 128;
            const r = (yVal + 409 * vVal + 128) >> 8;
            const g = (yVal - 100 * uVal - 208 * vVal + 128) >> 8;
            const b = (yVal + 516 * uVal + 128) >> 8;
            const dst = (yRow + col) << 2;
            out[dst] = r < 0 ? 0 : r > 255 ? 255 : r;
            out[dst + 1] = g < 0 ? 0 : g > 255 ? 255 : g;
            out[dst + 2] = b < 0 ? 0 : b > 255 ? 255 : b;
            out[dst + 3] = 255;
          }
        }
         context2d!.putImageData(fallbackImage, 0, 0);
       } else {
         return;
       }
      const nextRatio = frame.width / frame.height;
      if (ratio !== nextRatio) { ratio = nextRatio; callbacks.current.onRatioChange?.(nextRatio); }
      if (!ready) { ready = true; callbacks.current.onReady(true); }
    };
    clear();
    callbacks.current.onReady(false);
    if (!session) return clear;
    const unsubscribe = session.subscribe(userId, !thumbnail, frame => {
      if (!active) return;
      if (!frame) { clear(); return; }
      renderFrame(frame);
    });
    return () => {
      active = false;
      unsubscribe();
      clear();
      if (pipeline) {
        const { gl } = pipeline;
        gl.deleteTexture(pipeline.rgbaTex);
        gl.deleteTexture(pipeline.yTex);
        gl.deleteTexture(pipeline.uTex);
        gl.deleteTexture(pipeline.vTex);
        gl.deleteBuffer(pipeline.buffer);
        gl.deleteProgram(pipeline.rgbaProgram);
        gl.deleteProgram(pipeline.i420Program);
        gl.deleteShader(pipeline.vertexShader);
        gl.deleteShader(pipeline.rgbaFragShader);
        gl.deleteShader(pipeline.i420FragShader);
        pipeline = null;
      }
      fallbackImage = null;
      context2d = null;
    };
  }, [session, userId, thumbnail]);
  return <canvas ref={canvasRef} data-native-stream-owner={userId} data-native-stream-mode={thumbnail ? 'thumbnail' : 'live'}
    className={thumbnail ? 'w-full h-full object-cover filter blur-[4px] scale-[1.05] transition-all duration-500' : 'w-full h-full object-contain'}
    style={thumbnail ? undefined : { transform: 'translateZ(0)', willChange: 'transform' }} />;
}
