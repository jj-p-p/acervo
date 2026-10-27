import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Puerto fijo para que `tauri dev` (devUrl) lo encuentre siempre.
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
    // Sin source maps en el instalador.
    sourcemap: false,
  },
}));
