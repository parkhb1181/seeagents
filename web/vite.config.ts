/// <reference types="vitest/config" />
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    port: 5173,
    proxy: {
      '/api': {
        target: 'http://127.0.0.1:4747',
        // The backend only accepts its own Host header (DNS-rebinding guard).
        changeOrigin: true,
      },
    },
  },
  test: {
    environment: 'node',
    // Only how long a broken test takes to fail: some load the app anew, which is slow on a busy computer.
    testTimeout: 60_000,
    include: ['src/**/*.test.ts', 'src/**/*.test.tsx'],
  },
});
