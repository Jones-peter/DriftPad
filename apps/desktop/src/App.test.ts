import { describe, expect, it } from "vitest";
import { allMessageKeys, t } from "./i18n";

describe("desktop i18n catalog", () => {
  it("contains non-empty strings for every registered key", () => {
    const keys = allMessageKeys();
    expect(keys.length).toBeGreaterThan(0);
    for (const key of keys) {
      expect(t(key).trim().length).toBeGreaterThan(0);
    }
  });
});
