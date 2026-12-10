import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Fixed port so that `tauri dev` (devUrl) always finds it.
export default defineConfig(() => ({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1440,
    strictPort: true,
    host: false,
    watch: { ignored: ["**/src-tauri/**", "**/crates/**", "**/target/**"] },
  },
  build: {
    target: "es2022",
    // No source maps in the installer.
    sourcemap: false,
  },
}));
