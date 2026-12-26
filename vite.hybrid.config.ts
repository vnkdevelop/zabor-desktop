import { resolve } from 'node:path';
import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';
import { prototypeBuild } from './scripts/hybrid/prototype-build.mjs';

export default defineConfig(({ mode }) => ({
  root: resolve('src/renderer'),
  publicDir: false,
  base: './',
  plugins: [prototypeBuild(process.cwd(), { privateFrontend: mode === 'hybrid-private' || mode === 'hybrid-standard' }) as Plugin, react()],
  resolve: {
    alias: { '@renderer': resolve('src/renderer/src') }
  },
  build: {
    assetsInlineLimit: 1024 * 1024,
    outDir: resolve(mode === 'hybrid-standard' ? 'dist/hybrid-standard' : mode === 'hybrid-private' ? 'dist/hybrid-private' : 'dist/hybrid-prototype'),
    emptyOutDir: true,
    sourcemap: false
  }
}));
