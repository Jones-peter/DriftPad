import process from "node:process";
import { defineConfig } from "astro/config";
import starlight from "@astrojs/starlight";

export default defineConfig({
  site: process.env.ASTRO_SITE || "https://jones-peter.github.io",
  base: process.env.ASTRO_BASE || "/DriftPad",
  integrations: [
    starlight({
      title: "DriftPad",
      description: "Drift across screens. Open-source app to share one mouse and keyboard between two computers on one desk. Windows reference platform; Linux X11 backend; macOS untested.",
      logo: {
        src: "./public/logo.svg",
        alt: "DriftPad",
      },
      social: [
        { icon: "github", label: "GitHub", href: "https://github.com/Jones-peter/DriftPad" },
      ],
      favicon: "/logo.svg",
      customCss: ["./src/styles/theme.css"],
      sidebar: [
        {
          label: "Start Here",
          items: [
            { label: "Download & Install", slug: "docs/install" },
            { label: "Getting Started", slug: "docs/getting-started" },
            { label: "Plugins", slug: "docs/plugins" },
            { label: "Local Office", slug: "docs/office" },
            { label: "Multi-Monitor Desks", slug: "docs/multi-monitor" },
            { label: "OS Permissions & Limits", slug: "docs/permissions" },
            { label: "Platform Support Matrix", slug: "docs/support-matrix" },
          ],
        },
        {
          label: "Security & Networking",
          items: [
            { label: "Pairing & Trust Model", slug: "docs/pairing" },
            { label: "Firewall & Ports", slug: "docs/firewall" },
            { label: "Company Deployment", slug: "docs/company-deployment" },
          ],
        },
        {
          label: "Legal",
          items: [
            { label: "Privacy Policy", slug: "docs/privacy" },
            { label: "Terms of Use", slug: "docs/terms" },
          ],
        },
        {
          label: "Reference",
          items: [
            { label: "Wire Protocol v1", slug: "docs/protocol-spec" },
            { label: "Troubleshooting", slug: "docs/troubleshooting" },
            { label: "Contributing", slug: "docs/contributing" },
          ],
        },
      ],
    }),
  ],
});
