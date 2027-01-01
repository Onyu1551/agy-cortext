import { describe, expect, it } from 'vitest';
import { budgetTone, escapeHtml, pct, renderMarkdown } from '../utils';

describe('escapeHtml', () => {
  it('escapes all HTML metacharacters', () => {
    expect(escapeHtml(`<script>alert("x" & 'y')</script>`)).toBe(
      '&lt;script&gt;alert(&quot;x&quot; &amp; &#39;y&#39;)&lt;/script&gt;',
    );
  });
});

describe('renderMarkdown XSS & formatting safety', () => {
  it('returns empty placeholder for blank input', () => {
    expect(renderMarkdown('')).toContain('内容为空');
    expect(renderMarkdown('   \n  ')).toContain('内容为空');
  });

  it('strictly escapes HTML/XSS payloads across paragraphs, headings, lists, tables, and code fences', () => {
    const xssInput = [
      '# <img src=x onerror="alert(1)">',
      '',
      '<script>alert("xss")</script>',
      '',
      '- <svg onload=alert(2)>',
      '> <iframe src="javascript:alert(3)"></iframe>',
      '',
      '[evil](javascript:alert(4))',
      '[break](https://example.com" onmouseover="alert(5))',
      '',
      '| Col | Val |',
      '| --- | --- |',
      '| <b>x</b> | <script>y</script> |',
      '',
      '```html<script>',
      '<div onclick="evil()">hi</div>',
      '```',
    ].join('\n');

    const html = renderMarkdown(xssInput);
    expect(html).not.toContain('<script>');
    expect(html).not.toContain('<img');
    expect(html).not.toContain('<svg');
    expect(html).not.toContain('<iframe');
    expect(html).not.toContain('<a ');
    expect(html).toContain('&lt;script&gt;alert(&quot;xss&quot;)&lt;/script&gt;');

    // Parse rendered HTML into a real DOM container and assert zero executable tags or on* attributes
    const host = document.createElement('div');
    host.innerHTML = html;
    expect(host.querySelector('script, img, svg, iframe, a')).toBeNull();
    for (const el of Array.from(host.querySelectorAll('*'))) {
      for (const attr of Array.from(el.attributes)) {
        expect(attr.name.toLowerCase().startsWith('on')).toBe(false);
      }
    }
  });

  it('renders safe Markdown structures and non-navigating HTTPS links', () => {
    const md = [
      '## Heading **Bold**',
      '',
      'Use `**raw**` and *italic* with [Docs](https://example.com/docs).',
      '',
      '1. First',
      '2. Second',
      '',
      '---',
    ].join('\n');

    const html = renderMarkdown(md);
    expect(html).toContain('<h2 class="md-h2">Heading <strong>Bold</strong></h2>');
    expect(html).toContain('<code>**raw**</code>');
    expect(html).toContain('<em>italic</em>');
    expect(html).toContain('<span class="md-link" title="https://example.com/docs">Docs</span>');
    expect(html).toContain('<ol class="md-list"><li>First</li><li>Second</li></ol>');
    expect(html).toContain('<hr class="md-hr" />');
  });
});

describe('budgetTone and pct', () => {
  it('clamps percentages safely and guards zero/negative max', () => {
    expect(pct(0, 0)).toBe(0);
    expect(pct(50, -10)).toBe(0);
    expect(pct(-5, 100)).toBe(0);
    expect(pct(80, 100)).toBe(80);
    expect(pct(250, 100)).toBe(100);
  });

  it('classifies ok, warn (>=80%), and danger (overBudget or >max)', () => {
    expect(budgetTone(79, 100, false)).toBe('ok');
    expect(budgetTone(80, 100, false)).toBe('warn');
    expect(budgetTone(100, 100, false)).toBe('warn');
    expect(budgetTone(101, 100, false)).toBe('danger');
    expect(budgetTone(10, 100, true)).toBe('danger');
    expect(budgetTone(0, 0, false)).toBe('ok');
    expect(budgetTone(0, 0, true)).toBe('danger');
  });
});
