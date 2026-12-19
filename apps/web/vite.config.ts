import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig({
  plugins: [react()],
  server: {
    port: 5173,
    proxy: {
      '/state': 'http://127.0.0.1:7799',
      '/events': 'http://127.0.0.1:7799',
      '/files': 'http://127.0.0.1:7799',
      '/pause': 'http://127.0.0.1:7799',
      '/resume': 'http://127.0.0.1:7799',
      '/reconnect': 'http://127.0.0.1:7799',
      '/config': 'http://127.0.0.1:7799',
      '/parallel': 'http://127.0.0.1:7799',
      '/shell': 'http://127.0.0.1:7799',
      '/manage': 'http://127.0.0.1:7799',
      '/clipboard': 'http://127.0.0.1:7799',
      '/theme': 'http://127.0.0.1:7799',
      '/autostart': 'http://127.0.0.1:7799',
      '/shortcut': 'http://127.0.0.1:7799',
      '/autoupdate': 'http://127.0.0.1:7799',
      '/rest-on': 'http://127.0.0.1:7799',
      '/rest-off': 'http://127.0.0.1:7799',
      '/reveal': 'http://127.0.0.1:7799',
      '/relay': 'http://127.0.0.1:7799',
      '/update': 'http://127.0.0.1:7799',
      '/quit': 'http://127.0.0.1:7799'
    }
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true
  }
});
