// Media URLs. With Tauri they point to the `acervo://` protocol (contract in `backend.ts`); with
// the mock, SVG images are generated in memory so development can happen in the browser.

import { faceUrl, fullUrl, previewUrl, proxyUrl, thumbUrl, videoUrl } from "./backend.ts";

export interface MediaUrls {
  thumb(hash: string): string;
  preview(id: number): string;
  /** Full resolution (zoom). */
  full(id: number): string;
  video(id: number): string;
  proxy(id: number): string;
  face(id: number): string;
}

let current: MediaUrls = { thumb: thumbUrl, preview: previewUrl, full: fullUrl, video: videoUrl, proxy: proxyUrl, face: faceUrl };

export function setMediaUrls(urls: MediaUrls): void {
  current = urls;
}

export const media: MediaUrls = {
  thumb: (hash) => current.thumb(hash),
  preview: (id) => current.preview(id),
  full: (id) => current.full(id),
  video: (id) => current.video(id),
  proxy: (id) => current.proxy(id),
  face: (id) => current.face(id),
};
