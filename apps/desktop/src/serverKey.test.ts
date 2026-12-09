import { describe, expect, it } from 'vitest';
import { entityKey, homeServer, parseKey, setHomeServer } from './serverKey';

describe('serverKey', () => {
  it('round-trips home ids as bare numbers', () => {
    setHomeServer('h1');
    expect(homeServer()).toBe('h1');
    expect(entityKey('h1', 7)).toBe('7');
    expect(parseKey('7')).toEqual({ server: 'h1', id: 7 });
  });

  it('round-trips remote keys as server/id', () => {
    setHomeServer('h1');
    expect(entityKey('b', 7)).toBe('b/7');
    expect(parseKey('b/7')).toEqual({ server: 'b', id: 7 });
  });
});
