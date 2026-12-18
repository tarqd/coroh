import { defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "coroh-site",
    compatibilityDate: "2026-12-01",
    domains: ["coroh.tarq.space"],
    workersDev: false,
    assets: { notFoundHandling: "404-page" },
  },
});
