import { describe, expect, it } from 'vitest';
import { columnsThatFit, visibleColumns } from './paneWindow';

describe('pane window', () => {
  it('counts the columns that fit with splitters', () => {
    expect(columnsThatFit(564)).toBe(2);
    expect(columnsThatFit(560)).toBe(1);
    expect(columnsThatFit(843)).toBe(3);
    expect(columnsThatFit(200)).toBe(1);
    // Not measured yet: no limit.
    expect(columnsThatFit(0)).toBe(Infinity);
  });

  it('shows everything when it fits', () => {
    expect(visibleColumns(3, 3, 2)).toEqual({ start: 0, end: 3 });
    expect(visibleColumns(2, Infinity, 1, 5)).toEqual({ start: 0, end: 2 });
  });

  it('always includes the focused column, the third of three in an 820px window', () => {
    expect(visibleColumns(3, 2, 2)).toEqual({ start: 1, end: 3 });
    expect(visibleColumns(3, 2, 0, 1)).toEqual({ start: 0, end: 2 });
    expect(visibleColumns(3, 1, 1)).toEqual({ start: 1, end: 2 });
  });

  it('keeps the previous window while the focus stays inside it', () => {
    expect(visibleColumns(5, 2, 2, 1)).toEqual({ start: 1, end: 3 });
    expect(visibleColumns(5, 2, 1, 1)).toEqual({ start: 1, end: 3 });
    expect(visibleColumns(5, 3, 4, 9)).toEqual({ start: 2, end: 5 });
  });
});

it('leaves room for the wider splitters of a touch screen', () => {
  expect(columnsThatFit(580, 280, 44)).toBe(1);
  expect(columnsThatFit(604, 280, 44)).toBe(2);
});
