# Base58 alphabet — excludes visually ambiguous characters (0, O, I, l)
ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
BASE = len(ALPHABET)  # 58

# The timestamp is the first 8 chars of the 21-char ID
TIMESTAMP_CHAR_COUNT = 8

# Maximum encodable timestamp: 58^8 - 1 (8 Base58 chars)
MAX_TIMESTAMP = BASE**TIMESTAMP_CHAR_COUNT - 1  # 128_063_081_718_015
