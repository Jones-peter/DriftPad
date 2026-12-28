import { describe, expect, it } from "vitest";
import { formatBattery, formatVolume } from "./SystemStatusCard";

describe("system status formatting", () => {
  it("shows reported values and charging", () => {
    expect(formatBattery({ battery_percent: 73, charging: true })).toBe(
      "73% · Charging",
    );
    expect(formatBattery({ battery_percent: 41, charging: false })).toBe("41%");
    expect(formatVolume({ volume_percent: 40, muted: false })).toBe("40%");
    expect(formatVolume({ volume_percent: 40, muted: true })).toBe("Muted");
  });

  it("never invents a number for unavailable values", () => {
    expect(formatBattery({ battery_percent: null })).toBe("Unavailable");
    expect(formatBattery({})).toBe("Unavailable");
    expect(formatVolume({ volume_percent: null })).toBe("Unavailable");
    expect(formatVolume({})).toBe("Unavailable");
  });
});
