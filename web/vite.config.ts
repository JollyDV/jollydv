import { defineConfig } from "vite";

// The spike page is built only by `npm run build:spike` (`--mode spike`); the shipped bundle is the app alone.
export default defineConfig(({ mode }) => ({
  build: {
    rollupOptions: {
      input: mode === "spike" ? { main: "index.html", spike: "spike.html" } : { main: "index.html" },
    },
  },
}));
