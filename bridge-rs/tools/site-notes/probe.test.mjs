// Exercise the actual isolated probe with small synthetic DOM objects. No browser or network.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const source = readFileSync(new URL('../../src/site_memory/probe.js', import.meta.url), 'utf8');

function read(status, path, text, guest = false) {
  const location = new URL(path, 'https://www.example.org');
  const login = { innerText: 'Sign in', getClientRects: () => [1] };
  const action = {
    '@type': 'WebSite',
    potentialAction: { '@type': 'SearchAction', target: '/search?q={term}' },
  };
  const document = {
    readyState: 'complete',
    baseURI: location.href,
    body: { innerText: text },
    querySelector: () => null,
    querySelectorAll: selector => selector.startsWith('script')
      ? [{ textContent: JSON.stringify(action) }]
      : guest ? [login] : [],
    forms: [],
  };
  const performance = { getEntriesByType: () => [{ responseStatus: status }] };
  const result = runInNewContext(source, { URL, URLSearchParams, location, document, performance, signedDateFields: ["when"] });
  return JSON.parse(JSON.stringify(result));
}

test('signed-in failures contain only shape and outcome, never the entered value', () => {
  for (const status of [400, 404, 410, 422]) {
    assert.deepEqual(read(status, '/search?q=private', 'Sign out'), {
      guest: false, host: 'www.example.org', path: '/search', keys: ['q'], status, empty: false,
    });
  }
  assert.equal(read(404, '/search?q=private', 'Sign out. No results').empty, true);
  assert.equal(read(404, '/search?q=private&session=value', 'Sign out'), null);
  assert.equal(read(200, '/search?q=private', 'Sign out. Results'), null);
  assert.equal(read(200, '/search?q=private', 'Sign in to continue', true), null);
});

test('only a guest home page supplies a search declaration', () => {
  assert.deepEqual(read(200, '/', 'Search', true).declared, ['/search', 'q']);
  assert.deepEqual(read(200, '/', 'Sign out', true), {
    guest: false, host: 'www.example.org', path: '/', keys: [], status: 200,
  });
});

test('only signed field names can produce date annotations', () => {
  assert.deepEqual(read(404, '/search?q=x&when=18.12.2026', 'Sign out').keys, ['q', 'when:dd.mm.yyyy']);
  assert.deepEqual(read(404, '/search?q=x&other=18.12.2026', 'Sign out').keys, ['q', 'other']);
  assert.equal(read(404, '/search?q=x&when%3Add.mm.yyyy=x', 'Sign out'), null);
});
