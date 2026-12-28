import fs from 'node:fs';
import { resolve } from 'node:path';
import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';
import { prototypeBuild } from './scripts/hybrid/prototype-build.mjs';

const workspaceRoot = fs.realpathSync.native(process.cwd());

export default defineConfig(({ mode }) => ({
  root: resolve(workspaceRoot, 'src/renderer'),
  publicDir: false,
  base: './',
  plugins: [prototypeBuild(workspaceRoot, { productionFrontend: mode === 'hybrid-standard' }) as Plugin, react()],
  resolve: {
    alias: { '@renderer': resolve(workspaceRoot, 'src/renderer/src') }
  },
  build: {
    assetsInlineLimit: 1024 * 1024,
    outDir: resolve(workspaceRoot, mode === 'hybrid-standard' ? 'dist/hybrid-standard' : 'dist/hybrid-prototype'),
    emptyOutDir: true,
    sourcemap: false
  }
}));
