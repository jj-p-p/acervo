// URLs de medios. Con Tauri apuntan al protocolo `acervo://` (contrato en `backend.ts`); con
// el mock se generan imágenes SVG en memoria para poder desarrollar en el navegador.

import { faceUrl, previewUrl, thumbUrl, videoUrl } from "./backend.ts";

export interface MediaUrls {
  thumb(hash: string): string;
  preview(id: number): string;
  video(id: number): string;
  face(id: number): string;
}

let current: MediaUrls = { thumb: thumbUrl, preview: previewUrl, video: videoUrl, face: faceUrl };

export function setMediaUrls(urls: MediaUrls): void {
  current = urls;
}

export const media: MediaUrls = {
  thumb: (hash) => current.thumb(hash),
  preview: (id) => current.preview(id),
  video: (id) => current.video(id),
  face: (id) => current.face(id),
};
