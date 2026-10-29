// URLs de medios. Con Tauri apuntan al protocolo `acervo://` (contrato en `backend.ts`); con
// el mock se generan imágenes SVG en memoria para poder desarrollar en el navegador.

import { faceUrl, fullUrl, previewUrl, proxyUrl, thumbUrl, videoUrl } from "./backend.ts";

export interface MediaUrls {
  thumb(hash: string): string;
  preview(id: number): string;
  /** Resolución completa (zoom). */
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
