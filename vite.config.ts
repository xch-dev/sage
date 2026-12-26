/// <reference types="vitest/config" />
import { lingui } from '@lingui/vite-plugin';
import react from '@vitejs/plugin-react-swc';
import { readFileSync } from 'fs';
import path from 'path';
import { defineConfig, type Plugin } from 'vite';

const host = process.env.TAURI_DEV_HOST;

// Set by `pnpm sandbox` (scripts/sandbox.mjs), which runs the UI in a browser. See docs/sandbox.md.
const sandboxBridge = process.env.SAGE_SANDBOX_BRIDGE;

/** Loads the Tauri IPC stand-in before the app, so that it never ships outside the sandbox. */
function sandboxPlugin(): Plugin {
  return {
    name: 'sage-sandbox',
    apply: 'serve',
    configureServer(server) {
      // Read on every request, so that a change to the CSP applies without restarting.
      server.middlewares.use((_req, res, next) => {
        res.setHeader('Content-Security-Policy', sandboxCsp());
        next();
      });
    },
    transformIndexHtml: () => [
      {
        tag: 'script',
        attrs: { type: 'module', src: '/src/sandbox/install.ts' },
        injectTo: 'head-prepend',
      },
    ],
  };
}

function tauriConfig() {
  return JSON.parse(
    readFileSync(
      path.resolve(import.meta.dirname, 'src-tauri/tauri.conf.json'),
      'utf8',
    ),
  );
}

function appVersion(): string {
  return tauriConfig().version;
}

/**
 * The main window's CSP from `tauri.conf.json`, so that the sandbox catches anything it would
 * block. Tauri only applies it to built assets, so it never applies in `tauri dev`. Vite's dev
 * server needs two additions: an inline script for React Refresh, and a WebSocket for HMR.
 */
function sandboxCsp(): string {
  const csp: Record<string, string> = tauriConfig().app.security.csp;
  const directives = {
    ...csp,
    'script-src': `${csp['script-src']} 'unsafe-inline'`,
    'connect-src': `${csp['connect-src']} ws:`,
  };
  return Object.entries(directives)
    .map(([directive, sources]) => `${directive} ${sources}`)
    .join('; ');
}

// https://vitejs.dev/config/
export default defineConfig({
  plugins: [
    react({
      plugins: [['@lingui/swc-plugin', {}]],
    }),
    lingui(),
    ...(sandboxBridge ? [sandboxPlugin()] : []),
  ],
  define: sandboxBridge
    ? { __SAGE_SANDBOX_VERSION__: JSON.stringify(appVersion()) }
    : undefined,
  // The sandbox doesn't build the mini-apps, so keep Vite from scanning their entry points.
  optimizeDeps: sandboxBridge ? { entries: ['index.html'] } : undefined,
  clearScreen: false,
  server: sandboxBridge
    ? {
        // The launcher picks the port and passes it with `--port`.
        strictPort: true,
        host: '127.0.0.1',
        proxy: {
          '/__sandbox': {
            target: sandboxBridge,
            rewrite: (path) => path.replace(/^\/__sandbox/, ''),
          },
        },
        watch: {
          ignored: ['**/src-tauri/**', '**/.sandbox/**', '**/target/**'],
        },
      }
    : {
        port: 1420,
        strictPort: true,
        host: host || false,
        hmr: host
          ? {
              protocol: 'ws',
              host,
              port: 1421,
            }
          : undefined,
        watch: {
          ignored: ['**/src-tauri/**'],
        },
      },
  build: {
    chunkSizeWarningLimit: 2048,
  },
  resolve: {
    alias: {
      '@': path.resolve(import.meta.dirname, './src'),
    },
  },
  test: {
    // Built-in app tests run before workspace packages have a dist directory.
    alias: {
      'sage-app-ui': path.resolve(
        import.meta.dirname,
        'packages/sage-app-ui/src/index.ts',
      ),
      'sage-system-app-sdk': path.resolve(
        import.meta.dirname,
        'packages/sage-system-app-sdk/src/index.ts',
      ),
    },
    setupFiles: ['./src/bignumberConfig.ts'],
  },
});
