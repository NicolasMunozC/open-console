import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { fileURLToPath } from 'node:url';

const fakeImpl = fileURLToPath(new URL('./src/bridge.fake.js', import.meta.url));
const tauriImpl = fileURLToPath(new URL('./src/bridge.tauri.js', import.meta.url));

export default defineConfig(({ command, mode }) => {
  // The fake bridge exists only for development, tests and layout checks.
  // Production builds always bundle the real Tauri bridge.
  const useFake = command !== 'build' || mode === 'test';
  return {
    base: './',
    plugins: [svelte()],
    resolve: {
      conditions: ['browser'],
      alias: {
        '#bridge-impl': useFake ? fakeImpl : tauriImpl,
      },
    },
    build: {
      target: 'es2022',
      outDir: 'dist',
      assetsDir: 'assets',
      modulePreload: { polyfill: false },
      sourcemap: false,
    },
    test: {
      environment: 'jsdom',
      include: ['tests/**/*.test.js'],
      setupFiles: ['./tests/setup.js'],
    },
  };
});
