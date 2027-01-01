import { defineConfig, type Plugin } from 'vite';
import { viteSingleFile } from 'vite-plugin-singlefile';

/**
 * Place inline `<style>` in `<head>` and inline `<script type="module">` at the
 * end of `<body>` so the browser paints the pre-rendered themed shell immediately
 * before parsing/compiling JS (eliminating blank-screen flash on first cold open),
 * while escaping `</script` inside inline JS payloads so script breakout is impossible.
 */
function reorderSingleFileTags(): Plugin {
  return {
    name: 'reorder-singlefile-tags',
    enforce: 'post',
    generateBundle(_options, bundle) {
      for (const item of Object.values(bundle)) {
        if (item.type !== 'asset' || !item.fileName.endsWith('.html') || typeof item.source !== 'string') {
          continue;
        }
        let html = item.source;
        const styles: string[] = [];
        html = html.replace(/<style\b[^>]*>[\s\S]*?<\/style>/g, (m) => {
          styles.push(m.replace(/\s+(?:rel="stylesheet"|crossorigin(?:="[^"]*")?)/g, ''));
          return '';
        });
        const scripts: string[] = [];
        html = html.replace(/(<script\b[^>]*>)([\s\S]*?)(<\/script>)/g, (_m, open: string, body: string, close: string) => {
          const cleanOpen = open.replace(/\s+crossorigin(?:="[^"]*")?/g, '');
          const safeBody = body.replace(/<\/script/gi, '<\\/script');
          scripts.push(`${cleanOpen}${safeBody}${close}`);
          return '';
        });
        if (styles.length > 0) {
          html = html.replace('</head>', () => `${styles.join('')}</head>`);
        }
        if (scripts.length > 0) {
          html = html.replace('</body>', () => `${scripts.join('')}</body>`);
        }
        item.source = html;
      }
    },
  };
}

export default defineConfig({
  plugins: [viteSingleFile(), reorderSingleFileTags()],
  esbuild: {
    legalComments: 'none',
  },
  build: {
    target: 'es2022',
    minify: 'esbuild',
    cssMinify: true,
    modulePreload: false,
    assetsInlineLimit: 100000000,
    rollupOptions: {
      output: {
        inlineDynamicImports: true,
      },
    },
  },
});
