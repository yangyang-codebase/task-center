import test from 'node:test';
import assert from 'node:assert/strict';

import {
  DAY_END_MINUTES, DAY_START_MINUTES, beijingScheduleBlock, beijingWallToLocal, clipToWindow, freeGaps, needsTimeReview, parseLocalMinutes, percentInWindow, placeBlocks, scheduleTimeLabel, sliceOnDate,
} from '../../src/features/schedule/layout.ts';

function block(id, start, end) {
  return {
    id,
    task_id: 'task-1',
    start_at: start,
    end_at: end,
    revision: 1,
    created_at: '2026-10-30T00:00:00Z',
    updated_at: '2026-10-30T00:00:00Z',
  };
}

test('parseLocalMinutes accepts wall-clock values and rejects malformed ones', () => {
  assert.equal(parseLocalMinutes('2026-11-02T09:30'), 9 * 60 + 30);
  assert.equal(parseLocalMinutes('2026-11-02T00:00'), 0);
  assert.equal(parseLocalMinutes('2026-11-02T23:59'), 23 * 60 + 59);
  for (const bad of ['2026-11-02 09:30', '2026-11-02T24:00', '2026-11-02T09:60', '2026-11-02T9:30', 'x']) {
    assert.equal(parseLocalMinutes(bad), null, bad);
  }
});

test('Beijing board uses resolved instants across local midnight without guessing legacy times', () => {
  const original = { ...block('beijing', '2026-04-04T22:00', '2026-04-05T02:00'),
    start_utc_ms: Date.parse('2026-04-05T02:00:00Z'), end_utc_ms: Date.parse('2026-04-05T06:00:00Z') };
  const projected = beijingScheduleBlock(original);
  assert.equal(projected.start_at, '2026-04-05T10:00');
  assert.equal(projected.end_at, '2026-04-05T14:00');
  assert.equal(original.start_at, '2026-04-04T22:00', 'editing still receives the original local value');
  assert.equal(beijingScheduleBlock(block('old', '2026-04-04T22:00', '2026-04-05T02:00')).time_issue, 'start_unavailable');
  const local = beijingWallToLocal('2026-04-05T09:00');
  assert.equal(new Date(local).toISOString(), '2026-04-05T01:00:00.000Z');
});

test('sliceOnDate keeps same-day blocks inside one day', () => {
  const slice = sliceOnDate(block('a', '2026-11-02T09:00', '2026-11-02T10:30'), '2026-11-02');
  assert.deepEqual(slice, { start: 540, end: 630 });
  assert.equal(sliceOnDate(block('a', '2026-11-02T09:00', '2026-11-02T10:30'), '2026-11-03'), null);
});

test('sliceOnDate splits a cross-midnight block into two days', () => {
  const overnight = block('n', '2026-11-02T22:00', '2026-11-03T01:30');
  assert.deepEqual(sliceOnDate(overnight, '2026-11-02'), { start: 22 * 60, end: 24 * 60 });
  assert.deepEqual(sliceOnDate(overnight, '2026-11-03'), { start: 0, end: 90 });
  assert.equal(sliceOnDate(overnight, '2026-11-04'), null);
});

test('a midnight end does not create an extra slice on the following date', () => {
  const overnight = block('midnight', '2026-11-02T23:00', '2026-11-03T00:00');
  assert.deepEqual(sliceOnDate(overnight, '2026-11-02'), { start: 1380, end: 1440 });
  assert.equal(sliceOnDate(overnight, '2026-11-03'), null);
});

test('a repeated hour keeps both occurrence labels and the actual duration', () => {
  const repeated = { ...block('fold', '2026-11-01T01:45', '2026-11-01T01:15'),
    elapsed_minutes: 30, start_occurrence: 'first', end_occurrence: 'second', time_issue: null };
  assert.equal(needsTimeReview(repeated), true);
  assert.equal(scheduleTimeLabel(repeated, '2026-11-01', 105, 105), '01:45（第一次）–01:15（第二次） · 实际 30 分钟');
  const unresolved = { ...repeated, time_issue: 'start_repeated' };
  assert.equal(scheduleTimeLabel(unresolved, '2026-11-01', 105, 105), '01:45–01:15 · 实际 30 分钟 · 时间待确认');
});

test('placeBlocks puts overlapping blocks on separate tracks', () => {
  const placed = placeBlocks([
    block('a', '2026-11-02T09:00', '2026-11-02T11:00'),
    block('b', '2026-11-02T10:00', '2026-11-02T12:00'),
    block('c', '2026-11-02T11:00', '2026-11-02T11:30'),
  ], '2026-11-02');
  assert.deepEqual(placed.map((entry) => entry.block.id), ['a', 'b', 'c']);
  assert.deepEqual(placed.map((entry) => entry.track), [0, 1, 0]);
});

test('freeGaps returns the complement of the placed blocks inside the window', () => {
  const placed = placeBlocks([
    block('a', '2026-11-02T09:00', '2026-11-02T10:00'),
    block('b', '2026-11-02T09:30', '2026-11-02T11:00'),
  ], '2026-11-02');
  assert.deepEqual(freeGaps(placed), [[DAY_START_MINUTES, 540], [660, DAY_END_MINUTES]]);
});

test('freeGaps clamps blocks that start before the window', () => {
  const placed = placeBlocks([block('early', '2026-11-02T05:00', '2026-11-02T08:00')], '2026-11-02');
  assert.deepEqual(freeGaps(placed), [[480, DAY_END_MINUTES]]);
});

test('percentInWindow maps the window onto 0-100 and clamps nothing else', () => {
  assert.equal(percentInWindow(DAY_START_MINUTES), 0);
  assert.equal(percentInWindow(DAY_END_MINUTES), 100);
  assert.equal(percentInWindow((DAY_START_MINUTES + DAY_END_MINUTES) / 2), 50);
});

test('clipToWindow drops slices entirely outside 07:00-23:00', () => {
  assert.equal(clipToWindow(0, 90), null);
  assert.deepEqual(clipToWindow(5 * 60, 8 * 60), { start: 420, end: 480, clippedStart: true, clippedEnd: false });
  assert.deepEqual(clipToWindow(22 * 60, 24 * 60), { start: 1320, end: 1380, clippedStart: false, clippedEnd: true });
  assert.deepEqual(clipToWindow(540, 630), { start: 540, end: 630, clippedStart: false, clippedEnd: false });
});
