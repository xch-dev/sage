const ascii = (bytes: Uint8Array, start: number, length: number) =>
  String.fromCharCode(...bytes.subarray(start, start + length));

/** Whether an image file holds more than one frame: GIF, WebP, APNG or AVIF. */
export function isAnimatedImage(bytes: Uint8Array): boolean {
  if (ascii(bytes, 0, 4) === 'GIF8') {
    return hasSecondGifFrame(bytes);
  }

  if (ascii(bytes, 0, 4) === 'RIFF' && ascii(bytes, 8, 4) === 'WEBP') {
    // The extended header's flags: 0x02 marks an animation.
    return ascii(bytes, 12, 4) === 'VP8X' && (bytes[20] & 0x02) !== 0;
  }

  if (ascii(bytes, 1, 3) === 'PNG') {
    return hasPngAnimation(bytes);
  }

  // An AVIF image sequence names this brand in its file type box.
  return ascii(bytes, 4, 8) === 'ftypavis';
}

function hasSecondGifFrame(bytes: Uint8Array): boolean {
  const colorTableSize = (flags: number) =>
    flags & 0x80 ? 3 * 2 ** ((flags & 0x07) + 1) : 0;

  let offset = 13 + colorTableSize(bytes[10]);
  let frames = 0;

  while (offset < bytes.length) {
    const block = bytes[offset];

    if (block === 0x21) {
      offset += 2;
    } else if (block === 0x2c) {
      frames += 1;
      if (frames > 1) return true;
      offset += 11 + colorTableSize(bytes[offset + 9]);
    } else {
      return false;
    }

    // Both kinds of block end with a list of sized chunks, closed by an empty one.
    while (bytes[offset]) {
      offset += bytes[offset] + 1;
    }
    offset += 1;
  }

  return false;
}

function hasPngAnimation(bytes: Uint8Array): boolean {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let offset = 8;

  while (offset + 8 <= bytes.length) {
    const type = ascii(bytes, offset + 4, 4);
    // The animation header always comes before the first image data.
    if (type === 'acTL') return true;
    if (type === 'IDAT') return false;
    offset += view.getUint32(offset) + 12;
  }

  return false;
}
