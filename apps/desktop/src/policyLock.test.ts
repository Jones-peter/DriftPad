import { describe, expect, it } from "vitest";
import { isSettingLocked } from "./deskLayout";

describe("managed policy setting locks", () => {
  it("identifies locked and unlocked setting keys accurately", () => {
    const locked = ["clipboard_direction", "lan_discovery_enabled", "file_transfer_direction"];
    expect(isSettingLocked("clipboard_direction", locked)).toBe(true);
    expect(isSettingLocked("lan_discovery_enabled", locked)).toBe(true);
    expect(isSettingLocked("file_transfer_direction", locked)).toBe(true);
    expect(isSettingLocked("natural_scroll", locked)).toBe(false);
  });
});
