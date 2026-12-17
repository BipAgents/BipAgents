import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';
import {test} from 'node:test';
import assert from 'node:assert/strict';

const score = runInNewContext(readFileSync(new URL('../../assets/browser_suggestion.js', import.meta.url), 'utf8'));
test('an exact city beats a shorter prefix even with the option bonus', () => {
  const paris = score('Paris');
  assert.ok(paris('Paris, France') > paris('Paris Est') + 15);
});
test('Paris to Da Nang on February 3, returning March 1', () => {
  for (const name of ['Da Nang', 'Danang', 'Da-Nang', 'Đà Nẵng', 'Đà–Nẵng']) {
    assert.ok(score(name)('Đà Nẵng, Viêt Nam') > score(name)('Danang International AirportDAD'));
    assert.ok(score(name)('Danang') > 0);
    assert.equal(score(name)('Dade City'), 0);
  }
  assert.equal(score('-')('Paris'), 0);
});
