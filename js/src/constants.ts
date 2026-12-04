// Base58 alphabet — excludes visually ambiguous characters (0, O, I, l)
export const ALPHABET =
  "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
export const BASE = ALPHABET.length; // 58

// ID structure: [8-char timestamp][6-char counter][7-char random] = 21 chars
export const TIMESTAMP_CHAR_COUNT = 8;
export const COUNTER_CHAR_COUNT = 6;
export const RANDOM_CHAR_COUNT = 7;
export const ID_LENGTH =
  TIMESTAMP_CHAR_COUNT + COUNTER_CHAR_COUNT + RANDOM_CHAR_COUNT;

/** Largest timestamp (ms since epoch) a sparkid can encode: 58^8 - 1 (8 Base58 chars), around the year 6028. */
export const MAX_TIMESTAMP = BASE ** TIMESTAMP_CHAR_COUNT - 1; // 128_063_081_718_015

export const ASCII_MAX = 0x7f;
export const INVALID_BASE58_INDEX = 0xff;

// Reverse lookup shared by every decoder: char code -> Base58 index (0-57),
// or INVALID_BASE58_INDEX. Covers ASCII only; callers must handle char codes
// above ASCII_MAX, which read past the end as undefined.
export const BASE58_INDEX = new Uint8Array(ASCII_MAX + 1).fill(
  INVALID_BASE58_INDEX,
);
for (let i = 0; i < BASE; i++) BASE58_INDEX[ALPHABET.charCodeAt(i)] = i;
