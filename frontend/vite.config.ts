import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { gzipSync } from 'node:zlib'
import { defineConfig, type Plugin } from 'vite'
import react from '@vitejs/plugin-react'

const target = `http://127.0.0.1:${process.env.FFT_BACKEND_PORT ?? 8003}`

// fft serves these to browsers that accept them, which matters on a slow connection.
const compress: Plugin = {
  name: 'compress',
  apply: 'build',
  writeBundle({ dir }) {
    for (const file of readdirSync(dir + '/assets')) {
      if (!/\.(js|css)$/.test(file)) continue
      const path = dir + '/assets/' + file
      writeFileSync(path + '.gz', gzipSync(readFileSync(path), { level: 9 }))
    }
  },
}

export default defineConfig({
  plugins: [react(), compress],
  server: {
    host: '127.0.0.1',
    proxy: {
      '^/api(?:/|\\?|$)': {
        target,
        configure(proxy) {
          proxy.on('proxyReq', (out, req) => {
            // Only translate requests for this dev server's actual authority.
            const host = `127.0.0.1:${req.socket.localPort}`
            if (req.headers.host !== host) return
            out.setHeader('host', new URL(target).host)
            if (req.headers.origin === `http://${host}`) out.setHeader('origin', target)
          })
        },
      },
    },
  },
})
