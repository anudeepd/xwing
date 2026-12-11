import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import path from 'path'

/**
 * X-wing is server rendered: the Rust server owns the HTML, so this build only
 * produces the fingerprinted entries the embedded templates link. There is no
 * index.html and no dev-time HTML shell — `npm run dev` rebuilds on change and
 * the Rust server serves the result.
 */
export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: { '@': path.resolve(__dirname, './src') },
  },
  server: {
    proxy: {
      '/api': { target: 'http://127.0.0.1:8989', changeOrigin: true },
      '/_upload': { target: 'http://127.0.0.1:8989', changeOrigin: true },
      '/_auth': { target: 'http://127.0.0.1:8989', changeOrigin: true },
    },
  },
  build: {
    outDir: '../assets/static/assets',
    emptyOutDir: true,
    target: 'es2020',
    minify: 'esbuild',
    sourcemap: process.env.XWING_COVERAGE === "1",
    // The post-build step reads this to write xwing's own manifest, which is
    // what `asset()` in src/templates.rs resolves.
    manifest: true,
    // Every page links its own entry; nothing is preloaded by hand.
    modulePreload: false,
    // The four bundled font faces are referenced by absolute URL and copied by
    // the post-build step, so there is nothing for Vite to inline here.
    assetsInlineLimit: 4096,
    rollupOptions: {
      input: {
        app: path.resolve(__dirname, 'src/app.tsx'),
        editor: path.resolve(__dirname, 'src/editor.tsx'),
        admin: path.resolve(__dirname, 'src/admin.tsx'),
        style: path.resolve(__dirname, 'src/style.css'),
        // CSP bootstrap: linked from <head> before first paint so the stored
        // colour scheme is on <html> without any inline script.
        'color-scheme': path.resolve(__dirname, 'src/color-scheme.ts'),
      },
      output: {
        // src/templates.rs serves anything under /static/assets that matches
        // `-[A-Za-z0-9]{8}.js` as immutable. Rollup's default hash is base64url
        // and can contain `_`, which silently downgraded every entry to
        // revalidate-on-every-load; hex keeps the contract.
        hashCharacters: 'hex',
        entryFileNames: '[name]-[hash].js',
        chunkFileNames: 'chunk-[name]-[hash].js',
        assetFileNames: '[name]-[hash][extname]',
      },
    },
  },
})
