import process from "node:process";
import { defineConfig } from "astro/config";
import starlight from "@astrojs/starlight";

export default defineConfig({
  site: process.env.ASTRO_SITE || "https://jones-peter.github.io",
  base: process.env.ASTRO_BASE || "/DriftPad",
  integrations: [
    starlight({
      title: "Driftpad",
      description: "Open-source software KVM for Windows, macOS, and Linux.",
      logo: {
        src: "./public/logo.svg",
        alt: "Driftpad",
      },
      social: [
        { icon: "github", label: "GitHub", href: "https://github.com/Jones-peter/DriftPad" },
      ],
      customCss: ["./src/styles/theme.css"],
      sidebar: [
        {
          label: "Start Here",
          items: [
            { label: "Download & Install", slug: "docs/install" },
            { label: "Getting Started", slug: "docs/getting-started" },
            { label: "Extended & Multi-Monitor Desks", slug: "docs/multi-monitor" },
            { label: "OS Permissions & Service", slug: "docs/permissions" },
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
