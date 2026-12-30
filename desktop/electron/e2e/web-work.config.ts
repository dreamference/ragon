import { defineConfig } from "@playwright/test";

export default defineConfig({
  testMatch: "web-work.spec.ts",
  workers: 1,
  reporter: "list",
  use: {
    bypassCSP: true,
    locale: "en-US",
    launchOptions: { executablePath: process.env.CHROMIUM_EXECUTABLE },
  },
});
