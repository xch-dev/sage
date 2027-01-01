import { expect, it } from 'vitest';
import { isAnimatedImage } from './animatedImage';

const text = (value: string) => [...value].map((char) => char.charCodeAt(0));

// A 1x1 GIF with a two-colour table, a comment block, and the given number of frames.
function gif(frames: number, localTable = false): Uint8Array {
  const table = [0, 0, 0, 255, 255, 255];
  const frame = [
    ...[0x21, 0xf9, 4, 0, 3, 0, 0, 0],
    ...[0x2c, 0, 0, 0, 0, 1, 0, 1, 0, localTable ? 0x80 : 0],
    ...(localTable ? table : []),
    ...[2, 2, 0x4c, 0x01, 0],
  ];
  return new Uint8Array([
    ...text('GIF89a'),
    ...[1, 0, 1, 0, 0x80, 0, 0],
    ...table,
    ...[0x21, 0xfe, 3, 0x2c, 0x2c, 0x2c, 0],
    ...Array.from({ length: frames }, () => frame).flat(),
    0x3b,
  ]);
}

function webp(chunk: string, flags: number): Uint8Array {
  return new Uint8Array([
    ...text('RIFF'),
    ...[0, 0, 0, 0],
    ...text(`WEBP${chunk}`),
    ...[10, 0, 0, 0, flags, 0, 0, 0],
  ]);
}

function png(...chunks: string[]): Uint8Array {
  return new Uint8Array([
    ...[0x89, ...text('PNG'), 13, 10, 26, 10],
    ...chunks.flatMap((type) => [0, 0, 0, 1, ...text(type), 0, 0, 0, 0, 0]),
  ]);
}

it.each([
  ['a GIF with two frames', gif(2), true],
  ['a GIF whose frames have their own colours', gif(2, true), true],
  ['a GIF with one frame', gif(1), false],
  ['a GIF cut off in its first frame', gif(2).subarray(0, 30), false],
  ['an animated WebP', webp('VP8X', 0x12), true],
  ['a WebP with only transparency', webp('VP8X', 0x10), false],
  ['a simple WebP', webp('VP8 ', 0xff), false],
  ['an animated PNG', png('IHDR', 'acTL', 'IDAT'), true],
  ['a PNG', png('IHDR', 'IDAT', 'acTL'), false],
  [
    'an AVIF sequence',
    new Uint8Array([0, 0, 0, 32, ...text('ftypavis')]),
    true,
  ],
  ['an AVIF', new Uint8Array([0, 0, 0, 32, ...text('ftypavif')]), false],
  ['a JPEG', new Uint8Array([0xff, 0xd8, 0xff, 0xe0]), false],
  ['an empty file', new Uint8Array(), false],
])('recognizes %s', (_name, bytes, animated) => {
  expect(isAnimatedImage(bytes)).toBe(animated);
});
