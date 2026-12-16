// Exercise the actual isolated probe with small synthetic DOM objects. No browser or network.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const source = readFileSync(new URL('../../src/site_memory/probe.js', import.meta.url), 'utf8');

function read(status, path, text, guest = false, signedPair = null) {
  const location = new URL(path, 'https://www.example.org');
  const login = { innerText: 'Sign in', getClientRects: () => [1] };
  const action = {
    '@type': 'WebSite',
    potentialAction: { '@type': 'SearchAction', target: '/search?q={term}' },
  };
  const document = {
    readyState: 'complete',
    baseURI: location.href,
    body: {
      innerText: text,
      querySelectorAll: selector => selector.includes('[role=listitem]') && /^2 results/.test(text)
        ? [1, 2].map(() => ({getClientRects: () => [1], querySelector: () => true}))
        : [],
    },
    querySelector: () => null,
    querySelectorAll: selector => selector.startsWith('script')
      ? [{ textContent: JSON.stringify(action) }]
      : guest ? [login] : [],
    forms: [],
  };
  const performance = { getEntriesByType: () => [{ responseStatus: status }] };
  const result = runInNewContext(source, { URL, URLSearchParams, location, document, performance, signedPair, following: false, expectedTrip: null, signedDateFields: ["when"] });
  return JSON.parse(JSON.stringify(result));
}

test('signed-in failures contain only shape and outcome, never the entered value', () => {
  for (const status of [400, 404, 410, 422]) {
    assert.deepEqual(read(status, '/search?q=private', 'Sign out'), {
      guest: false, host: 'www.example.org', path: '/search', keys: ['q'], status,
    });
  }
  // An HTTP failure is definitive even when the error page also says "no results".
  assert.equal(read(404, '/search?q=private', 'Sign out. No results').empty, undefined);
  assert.equal(read(200, '/search?q=private', 'No results', true).empty, true);
  assert.equal(read(404, '/search?q=private&session=value', 'Sign out'), null);
  assert.equal(read(200, '/search?q=private', 'Sign out. Results'), null);
  assert.equal(read(200, '/search?q=private', 'Sign in to continue', true), null);
});

test('only a guest home page supplies a search declaration', () => {
  assert.deepEqual(read(200, '/', 'Search', true).declared, ['/search', 'q']);
  assert.deepEqual(read(200, '/', 'Sign out', true), {
    guest: false, host: 'www.example.org', path: '/', keys: [], status: 200, redirected: false,
  });
});

test('only signed field names can produce date annotations', () => {
  assert.deepEqual(read(404, '/search?q=x&when=18.12.2026', 'Sign out').keys, ['q', 'when:dd.mm.yyyy']);
  assert.deepEqual(read(404, '/search?q=x&other=18.12.2026', 'Sign out').keys, ['q', 'other']);
  assert.equal(read(404, '/search?q=x&when%3Add.mm.yyyy=x', 'Sign out'), null);
});

test('only the two signed fields on a public result page can supply candidate codes', () => {
  const pair = ['/depart', 'start', 'end'];
  const page = '/depart?start=901234&end=456&when=18.12.2026';
  const result = read(200, page, '2 results', true, pair);
  assert.deepEqual(result.codes, ['901234', '456']);
  assert.equal(JSON.stringify(result).includes('2026'), false);
  assert.equal(read(200, page, '2 results', true).codes, undefined);
  for (const [status, path, text, guest] of [
    [200, page, '2 results. Sign out', true], [200, page, '2 results', false],
    [200, page, 'Sign in to continue. 2 results', true], [200, page, 'No results', true],
    [200, page + '&end=456', '2 results', true], [200, page + '&session=secret', '2 results', true],
    [200, page.replace('901234', 'Alice'), '2 results', true],
    [200, page.replace('/depart', '/other'), '2 results', true],
    [404, page, '2 results', true],
  ]) assert.equal(read(status, path, text, guest, pair)?.codes, undefined);
});

test('an ambiguous early day can only reuse the exact signed date layout', () => {
  const pair = ['/depart', 'start', 'end', 'when:dd.mm.yyyy'];
  const keys = (url, config) => read(404, url, 'Bad request', false, config).keys;
  assert.deepEqual(keys('/depart?when=03.02.2027', pair), ['when:dd.mm.yyyy']);
  assert.deepEqual(keys('/depart?when=03/02/2027', pair), ['when']);
  assert.deepEqual(keys('/other?when=03.02.2027', pair), ['when']);
  assert.deepEqual(keys('/depart?when=03.02.2027', null), ['when']);
});
