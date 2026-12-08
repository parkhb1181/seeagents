import { afterEach, describe, expect, it, vi } from 'vitest';
import { attachedFilename, attachmentLines, messageAttachments, imageForUpload, PHONE_MAX_BYTES } from './attach';
import { seal } from './phone';

const jpeg = (bytes: number) => 'data:image/jpeg;base64,' + 'A'.repeat(Math.ceil(bytes / 3) * 4);

describe('phone image uploads', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('fits the largest permitted image in the sealed 256 KiB request', () => {
    const env = seal(new Uint8Array(32), {
      method: 'POST', path: '/api/attachments', rid: 'r'.repeat(16), ts: 1_800_000_000_000,
      body: { data: jpeg(PHONE_MAX_BYTES) },
    });
    const body = JSON.stringify({ device: 'p_' + '0'.repeat(32), env });
    expect(new TextEncoder().encode(body).byteLength).toBeLessThanOrEqual(256 * 1024);
  });

  it('resizes a small-dimension 160 KiB photo until its encoded data fits', async () => {
    const size = 160 * 1024;
    const smaller = jpeg(100 * 1024);
    vi.stubGlobal('FileReader', class {
      result = jpeg(size);
      onload?: () => void;
      readAsDataURL() { this.onload?.(); }
    });
    vi.stubGlobal('Image', class {
      naturalWidth = 480;
      naturalHeight = 360;
      onload?: () => void;
      set src(_: string) { this.onload?.(); }
    });
    const toDataURL = vi.fn().mockReturnValueOnce(jpeg(size)).mockReturnValue(smaller);
    vi.stubGlobal('document', { createElement: () => ({
      getContext: () => ({ fillRect() {}, drawImage() {} }), toDataURL,
    }) });
    const file = new Blob([new Uint8Array(size)], { type: 'image/jpeg' });
    expect(await imageForUpload(file, PHONE_MAX_BYTES)).toBe(smaller);
    expect(toDataURL).toHaveBeenCalledTimes(2);
  });
});

it('restores mixed image and document markers, including Windows paths and Unicode labels', () => {
  const id = '20d002a2-e6a8-44c5-b9b1-b57b02ee42fb';
  const image = '/tmp/attachments/' + id + '.png';
  const doc = 'C:\\tmp\\attachments\\' + id + '--한글 name.xlsx';
  expect(attachedFilename(doc)).toBe('한글 name.xlsx');
  const markers = attachmentLines([doc, image]);
  expect(markers.startsWith('[Attached file: ')).toBe(true);
  expect(messageAttachments('hello\n' + markers)).toEqual({ text: 'hello', names: [id + '--한글 name.xlsx', id + '.png'] });
});
