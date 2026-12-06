import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';
import tailwindcss from '@tailwindcss/vite';

const output = fileURLToPath(new URL('../../tmp/ep09/frontend-dist', import.meta.url));
export default defineConfig({ plugins: [tailwindcss()], build: { outDir: output, emptyOutDir: true } });
