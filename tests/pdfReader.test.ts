import test from 'node:test';
import assert from 'node:assert/strict';
import {
  READER_LIMITS,
  ThumbnailLruCache,
  clampPageIndex,
  clampZoom,
  computeReadingProgress,
  formatBytesCompact,
  getPageStep,
  getVisiblePageIndices,
  guessAttachmentMime,
  normalizeRotation,
  renameBookmarkInList,
  shouldRenderPageCanvas,
  toggleBookmarkList,
  validateExternalLink,
} from '../src/reader/readerModel';

test('computes continuous, single, and two-page spread indices accurately', () => {
  assert.deepEqual(getVisiblePageIndices('continuous', 2, 4), [0, 1, 2, 3]);
  assert.deepEqual(getVisiblePageIndices('single', 2, 4), [2]);
  assert.deepEqual(getVisiblePageIndices('two-page', 0, 5), [0, 1]);
  assert.deepEqual(getVisiblePageIndices('two-page', 3, 5), [2, 3]);
  assert.deepEqual(getVisiblePageIndices('two-page', 4, 5), [4]);
  assert.equal(getPageStep('two-page'), 2);
  assert.equal(getPageStep('single'), 1);
  assert.equal(getVisiblePageIndices('single', 0, 0).length, 0);
});

test('computes reading progress and clamps zoom, page indices, and rotations', () => {
  assert.equal(computeReadingProgress(0, 0), 0);
  assert.equal(computeReadingProgress(0, 1), 1);
  assert.equal(computeReadingProgress(4, 10), 0.5);
  assert.equal(computeReadingProgress(9, 10), 1);

  assert.equal(clampZoom(Number.NaN), READER_LIMITS.defaultZoom);
  assert.equal(clampZoom(0.1), READER_LIMITS.minZoom);
  assert.equal(clampZoom(9.0), READER_LIMITS.maxZoom);

  assert.equal(clampPageIndex(-5, 10), 0);
  assert.equal(clampPageIndex(99, 10), 9);

  assert.equal(normalizeRotation(-90), 270);
  assert.equal(normalizeRotation(450), 90);
  assert.equal(normalizeRotation(Number.NaN), 0);
});

test('virtualized render window shrinks cleanly under low-memory pressure', () => {
  // Large 250-page document in continuous mode keeps only active window rendered
  const renderedNormal = Array.from({ length: 250 }, (_, i) => i).filter((i) =>
    shouldRenderPageCanvas(i, 120, 'continuous', false)
  );
  assert.deepEqual(renderedNormal, [118, 119, 120, 121, 122]);

  const renderedLowMem = Array.from({ length: 250 }, (_, i) => i).filter((i) =>
    shouldRenderPageCanvas(i, 120, 'continuous', true)
  );
  assert.deepEqual(renderedLowMem, [119, 120, 121]);

  assert.equal(shouldRenderPageCanvas(5, 5, 'single', true), true);
  assert.equal(shouldRenderPageCanvas(4, 5, 'two-page', true), true);
});

test('validates external link schemes strictly (blocks javascript, file, intent, data)', () => {
  assert.equal(validateExternalLink('https://example.org/docs').allowed, true);
  assert.equal(validateExternalLink('http://localhost:3000').allowed, true);
  assert.equal(validateExternalLink('mailto:team@example.org').allowed, true);
  assert.equal(validateExternalLink('tel:+15551234567').allowed, true);

  assert.equal(validateExternalLink('javascript:alert(1)').allowed, false);
  assert.equal(validateExternalLink('file:///etc/passwd').allowed, false);
  assert.equal(validateExternalLink('intent://scan/#Intent;end').allowed, false);
  assert.equal(validateExternalLink('data:text/html,<script>alert(1)</script>').allowed, false);
  assert.equal(validateExternalLink('   ').allowed, false);
});

test('manages persistent bookmarks CRUD cleanly', () => {
  const step1 = toggleBookmarkList([], 5, 'Chapter 2', () => 'bm-5');
  assert.equal(step1.added, true);
  assert.equal(step1.bookmarks.length, 1);

  const step2 = toggleBookmarkList(step1.bookmarks, 1, 'Intro', () => 'bm-1');
  assert.deepEqual(step2.bookmarks.map((b) => b.pageIndex), [1, 5]);

  const renamed = renameBookmarkInList(step2.bookmarks, 'bm-5', 'Key Terms');
  assert.equal(renamed.find((b) => b.id === 'bm-5')?.label, 'Key Terms');

  const removed = toggleBookmarkList(renamed, 5, undefined, () => 'unused');
  assert.equal(removed.added, false);
  assert.equal(removed.bookmarks.length, 1);
});

test('LRU thumbnail cache evicts oldest entries and trims under low memory', () => {
  const cache = new ThumbnailLruCache(4);
  cache.set('p0', 'd0');
  cache.set('p1', 'd1');
  cache.set('p2', 'd2');
  cache.set('p3', 'd3');
  assert.equal(cache.get('p0'), 'd0'); // Refresh p0
  cache.set('p4', 'd4'); // Evicts p1
  assert.equal(cache.get('p1'), undefined);
  assert.equal(cache.get('p0'), 'd0');
  assert.equal(cache.size, 4);

  cache.trimTo(2);
  assert.equal(cache.size, 2);

  cache.clear();
  assert.equal(cache.size, 0);
});

test('formats attachment sizes and guesses MIME types safely', () => {
  assert.equal(formatBytesCompact(0), '0 B');
  assert.equal(formatBytesCompact(512), '512 B');
  assert.equal(formatBytesCompact(2048), '2.0 KB');
  assert.equal(guessAttachmentMime('notes.PDF'), 'application/pdf');
  assert.equal(guessAttachmentMime('table.csv'), 'text/csv');
  assert.equal(guessAttachmentMime('blob.bin'), 'application/octet-stream');
});
