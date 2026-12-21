import { defineConfig } from "astro/config";
import starlight from "@astrojs/starlight";

export default defineConfig({
  site: "https://jones-peter.github.io",
  base: "/DriftPad",
  integrations: [
    starlight({
      title: "Driftpad",
      description: "Open-source software KVM for Windows, macOS, and Linux.",
      customCss: ["./src/styles/theme.css"],
      sidebar: [
        {
          label: "Guide",
          items: [
            { label: "Download & Install", slug: "docs/install" },
            { label: "Getting Started", slug: "docs/getting-started" },
            { label: "Platform Support Matrix", slug: "docs/support-matrix" },
          ],
        },
      ],
    }),
  ],
});
