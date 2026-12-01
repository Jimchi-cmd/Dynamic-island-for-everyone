import { describe, expect, it } from 'vitest';
import { keyLooksValid, navStartArgs, parseStatus, permissionsFor } from './settings';

describe('navStartArgs', () => {
  it('passes a picked place ID, and only a safe one', () => {
    const t = { label: '', destination: 'Garden City', origin: 'Ntinda', mode: 'drive' as const, placeId: 'ChIJ_x-1' };
    expect(navStartArgs(t)).toContain('--place-id');
    expect(navStartArgs({ ...t, placeId: 'bad id;rm' })).not.toContain('--place-id');
  });

  it('builds the command line', () => {
    expect(navStartArgs({ label: ' Work ', destination: 'Kampala Road', origin: 'Ntinda', mode: 'drive' })).toEqual([
      'nav', 'start', 'Kampala Road', '--from', 'Ntinda', '--mode', 'drive', '--label', 'Work',
    ]);
  });

  it('needs a destination and an origin', () => {
    expect(navStartArgs({ label: '', destination: ' ', origin: 'A', mode: 'drive' })).toHaveProperty('error');
    expect(navStartArgs({ label: '', destination: 'B', origin: '', mode: 'walk' })).toHaveProperty('error');
  });

  it('refuses values that look like options', () => {
    expect(navStartArgs({ label: '', destination: '--evil', origin: 'A', mode: 'drive' })).toHaveProperty('error');
  });
});

describe('parseStatus', () => {
  it('reads the island status', () => {
    const s = parseStatus('{"version":"0.1.0","running":true,"autostart":false,"routesKey":true,"trip":null}');
    expect(s).toEqual({
      version: '0.1.0',
      running: true,
      autostart: false,
      routesKey: true,
      trip: null,
      alarms: [],
      spotifyLinked: false,
    });
  });
});

describe('keyLooksValid', () => {
  it('recognises the Google key shape', () => {
    expect(keyLooksValid('AIza' + 'x'.repeat(35))).toBe(true);
    expect(keyLooksValid('hello')).toBe(false);
  });
});

describe('permissionsFor', () => {
  it('has guidance for every OS', () => {
    for (const os of ['macos', 'windows', 'linux']) expect(permissionsFor(os).length).toBeGreaterThan(0);
  });
});

import { alarmAddArgs, describeDays, formatAlarmTime } from './settings';

describe('alarms', () => {
  it('builds alarm add arguments', () => {
    expect(alarmAddArgs('07:30', ' Gym ', 0b0111110)).toEqual([
      'alarm', 'add', '07:30', '--label', 'Gym', '--days', 'mon,tue,wed,thu,fri',
    ]);
    expect(alarmAddArgs('21:00', '', 0)).toEqual(['alarm', 'add', '21:00']);
    expect(alarmAddArgs('', '', 0)).toHaveProperty('error');
  });

  it('describes days and times', () => {
    expect(describeDays(0)).toBe('Once');
    expect(describeDays(0b0101010)).toBe('Mon, Wed, Fri');
    expect(describeDays(0b1000001)).toBe('Weekends');
    expect(formatAlarmTime({ hour: 0, minute: 5 }, false)).toBe('12:05 AM');
    expect(formatAlarmTime({ hour: 18, minute: 0 }, true)).toBe('18:00');
  });
});

import { parsePage, signalBars } from './settings';

describe('connections', () => {
  it('reads the page the island asked for', () => {
    expect(parsePage('wifi:My Cafe:2')).toEqual({ page: 'connections', ssid: 'My Cafe:2' });
    expect(parsePage('bluetooth')).toEqual({ page: 'connections', ssid: null });
    expect(parsePage(null)).toBeNull();
    expect(parsePage('pro')).toEqual({ page: 'extras', ssid: null });
    expect(parsePage('reply:n7')).toEqual({ page: 'connections', ssid: null, reply: 'n7' });
    expect(parsePage('reply:../x')).toEqual({ page: 'reply', ssid: null });
  });

  it('draws signal bars', () => {
    expect(signalBars(90)).toBe('▂▄▆');
    expect(signalBars(20)).toBe('▂··');
  });
});

import { readFileSync } from 'node:fs';
import { SWITCH_NAMES } from './settings';

describe('switches', () => {
  it('match the ones the island understands', () => {
    const rust = readFileSync(new URL('../../crates/islet-core/src/prefs.rs', import.meta.url), 'utf8');
    const list = rust.match(/pub const SWITCHES: \[&str; \d+\] = \[([^\]]*)\]/)?.[1] ?? '';
    const names = [...list.matchAll(/"([a-z-]+)"/g)].map((m) => m[1]).sort();
    expect(Object.values(SWITCH_NAMES).sort()).toEqual(names);
  });
});

import { ACCENTS, CARD_BUTTONS, CC_BUTTONS, CC_STYLES, ccOrder, cardShows, moveButton, PERFORMANCE, STYLES } from './settings';

describe('looks', () => {
  const rust = readFileSync(new URL('../../crates/islet-core/src/prefs.rs', import.meta.url), 'utf8');

  it('offer the accent colours the island knows, in the same RGB', () => {
    const block = rust.match(/pub const ACCENTS: [^=]*= \[([\s\S]*?)\];/)?.[1] ?? '';
    const fromRust = [...block.matchAll(/\("([a-z]+)", \[(\d+), (\d+), (\d+)\]\)/g)].map(
      (m) => [m[1], '#' + [m[2], m[3], m[4]].map((n) => Number(n).toString(16).padStart(2, '0')).join('')] as const,
    );
    expect(fromRust.length).toBeGreaterThan(6);
    expect(Object.entries(ACCENTS)).toEqual(fromRust);
  });

  it('offer the styles the island knows', () => {
    const list = rust.match(/pub const STYLES: \[&str; \d+\] = \[([^\]]*)\]/)?.[1] ?? '';
    expect(STYLES.map((s) => s.id)).toEqual([...list.matchAll(/"([a-z-]+)"/g)].map((m) => m[1]));
  });

  it('offer the Control Centre layouts and buttons the island knows', () => {
    const styles = rust.match(/pub const CC_STYLES: \[&str; \d+\] = \[([^\]]*)\]/)?.[1] ?? '';
    expect(CC_STYLES.map((s) => s.id)).toEqual([...styles.matchAll(/"([a-z-]+)"/g)].map((m) => m[1]));
    const buttons = rust.match(/pub const CC_BUTTONS: \[&str; \d+\] = \[([^\]]*)\]/)?.[1] ?? '';
    expect(CC_BUTTONS.map((b) => b.id)).toEqual([...buttons.matchAll(/"([a-z-]+)"/g)].map((m) => m[1]));
  });

  it("keep every button in the order, with the user's first", () => {
    const o = ccOrder(['lock', 'nonsense', 'lock', 'wifi']);
    expect(o.slice(0, 3)).toEqual(['lock', 'wifi', 'bluetooth']);
    expect([...o].sort()).toEqual(CC_BUTTONS.map((b) => b.id).sort());
    expect(moveButton(['a', 'b', 'c'], 'b', -1)).toEqual(['b', 'a', 'c']);
    expect(moveButton(['a', 'b', 'c'], 'c', 1)).toEqual(['a', 'b', 'c']);
  });

  it('offer the clock-card buttons the island knows', () => {
    const block = rust.match(/pub const CARD_BUTTONS: [^=]*= \[([\s\S]*?)\];/)?.[1] ?? '';
    const fromRust = [...block.matchAll(/\("([a-z]+)", "([^"]+)"\)/g)].map((m) => [m[1], m[2]]);
    expect(CARD_BUTTONS.map((b) => [b.id, b.label])).toEqual(fromRust);
    const optIn = rust.match(/pub const CARD_OPT_IN: [^=]*= \[([^\]]*)\]/)?.[1] ?? '';
    expect(CARD_BUTTONS.filter((b) => b.optIn).map((b) => b.id)).toEqual([...optIn.matchAll(/"([a-z]+)"/g)].map((m) => m[1]));
  });

  it('show opt-in buttons only once switched on', () => {
    const todo = CARD_BUTTONS.find((b) => b.id === 'todo')!;
    const timer = CARD_BUTTONS.find((b) => b.id === 'timer')!;
    expect([cardShows(todo, null), cardShows(timer, null)]).toEqual([false, true]);
    expect(cardShows(todo, { cardShown: ['todo'] })).toBe(true);
    expect(cardShows(timer, { cardHidden: ['timer'] })).toBe(false);
  });

  it('offer the performance modes the island knows', () => {
    const limits = readFileSync(new URL('../../crates/islet-core/src/limits.rs', import.meta.url), 'utf8');
    const list = limits.match(/pub const MODES: \[&str; \d+\] = \[([^\]]*)\]/)?.[1] ?? '';
    expect(PERFORMANCE.map((m) => m.id)).toEqual([...list.matchAll(/"([a-z]+)"/g)].map((m) => m[1]));
  });
});

import { parseStreak, streakLine } from './settings';

describe('focus streak', () => {
  it('reads the numbers and ignores anything odd', () => {
    expect(parseStreak('{"days":3,"today":1,"best":7,"rounds":20}')).toEqual({ days: 3, today: 1, best: 7, rounds: 20 });
    expect(parseStreak('{"days":"3","today":-1}')).toEqual({ days: 0, today: 0, best: 0, rounds: 0 });
  });

  it('says what today still needs', () => {
    expect(streakLine({ days: 3, today: 2, best: 7, rounds: 20 })).toBe('3 days in a row: 2 rounds done today. Best: 7 days.');
    expect(streakLine({ days: 3, today: 0, best: 3, rounds: 9 })).toBe(
      '3 days in a row: finish a round today to keep it going. Best: 3 days.',
    );
    expect(streakLine({ days: 1, today: 1, best: 1, rounds: 1 })).toBe('Day 1 of a new streak: 1 round done today. Best: 1 day.');
    expect(streakLine({ days: 0, today: 0, best: 4, rounds: 12 })).toBe(
      'No streak right now. Finish a focus round to start one. Best: 4 days.',
    );
  });
});

import { formatMinutes, lessonAddArgs, parseLessons } from './settings';

describe('class timetable', () => {
  it('reads lessons and drops anything that is not one', () => {
    const json = '[{"day":0,"start":540,"end":600,"name":"Maths","room":"Room 4"},{"day":9,"name":"x"},{"day":2,"start":480,"end":540,"name":"Art"}]';
    expect(parseLessons(json)).toEqual([
      { day: 0, start: 540, end: 600, name: 'Maths', room: 'Room 4' },
      { day: 2, start: 480, end: 540, name: 'Art', room: '' },
    ]);
    expect(parseLessons('{}')).toEqual([]);
  });

  it('formats times both ways', () => {
    expect(formatMinutes(540, true)).toBe('09:00');
    expect(formatMinutes(870, false)).toBe('2:30 PM');
  });

  it('builds the add command or says what is missing', () => {
    expect(lessonAddArgs(0, '09:00', '10:00', ' Maths ', 'Room 4')).toEqual([
      'class', 'add', 'mon', '09:00', '10:00', 'Maths', '--room', 'Room 4',
    ]);
    expect(lessonAddArgs(4, '9:00', '10:30', 'Art', '')).toEqual(['class', 'add', 'fri', '9:00', '10:30', 'Art']);
    expect(lessonAddArgs(0, '09:00', '10:00', '', '')).toEqual({ error: 'Give the lesson a name.' });
    expect(lessonAddArgs(0, '', '10:00', 'Maths', '')).toEqual({ error: 'Pick when it starts and ends.' });
    expect(lessonAddArgs(0, '10:00', '9:00', 'Maths', '')).toEqual({ error: 'A lesson ends after it starts.' });
    expect(lessonAddArgs(0, '09:00', '10:00', '-x', '')).toEqual({ error: 'Names cannot start with "-".' });
  });
});

import { parsePairing, qrPath } from './settings';

describe('phone pairing', () => {
  const rows = Array.from({ length: 21 }, (_, y) => (y === 0 ? '1'.repeat(21) : '0'.repeat(21)));

  it('reads what the phone scans and refuses anything odd', () => {
    const ok = parsePairing(JSON.stringify({ uri: 'islet://pair?h=192.168.1.20&p=47821&k=abc', rows, hosts: ['192.168.1.20'], port: 47821 }));
    expect(ok?.port).toBe(47821);
    expect(ok?.rows.length).toBe(21);
    expect(parsePairing(JSON.stringify({ uri: 'https://example.com', rows }))).toBeNull();
    expect(parsePairing(JSON.stringify({ uri: 'islet://pair?x', rows: ['1<script>'] }))).toBeNull();
    expect(parsePairing(JSON.stringify({ uri: 'islet://pair?x', rows: rows.slice(1).concat('01') }))).toBeNull();
  });

  it('draws a square for each dark module', () => {
    expect(qrPath(['10', '01'])).toBe('M0 0h1v1h-1zM1 1h1v1h-1z');
  });
});
