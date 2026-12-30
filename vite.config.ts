import { resolve } from 'node:path';
import { defineConfig } from 'vite';

export default defineConfig({
  root: resolve(__dirname, 'src'),
  publicDir: resolve(__dirname, 'assets'),
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    outDir: resolve(__dirname, 'dist'),
    emptyOutDir: true,
    target: ['es2022', 'chrome110', 'safari15'],
    rollupOptions: {
      input: {
        pet: resolve(__dirname, 'src/pet.html'),
        bubble: resolve(__dirname, 'src/bubble.html'),
        card: resolve(__dirname, 'src/card.html'),
        heatmap: resolve(__dirname, 'src/heatmap.html'),
        settings: resolve(__dirname, 'src/settings.html'),
      },
    },
  },
});
