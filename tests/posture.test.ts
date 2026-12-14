import { describe, expect, it } from "vitest";
import { CIS_URL, fmtRun, LOG_LIMIT, postureLinks, priorityLabel, priorityTone, pushLog, SCAN_BUTTONS } from "../src/posture";

// The ranking, headline and PDF are built in Rust and tested there (src-tauri/src/posture/tests.rs).
// This file covers the small pieces of the page that stay in TypeScript.

describe("cloud posture scan page", () => {
  it("links to this release's commands page and source", () => {
    const l = postureLinks("0.2.3");
    expect(l.commands).toBe("https://github.com/zaclohrenz/AssessIT/blob/v0.2.3/posture/COMMANDS.md");
    expect(l.source).toBe("https://github.com/zaclohrenz/AssessIT/tree/v0.2.3/posture");
    expect(postureLinks("v0.2.3").commands).toBe(l.commands);
  });

  it("offers exactly the providers Rust accepts, each with a logo and a plain description of what happens", () => {
    expect(SCAN_BUTTONS.map((b) => b.id).sort()).toEqual(["aws", "google", "microsoft"]);
    for (const b of SCAN_BUTTONS) expect([b.logo, b.how, b.covers].every(Boolean)).toBe(true);
  });

  it("says the Microsoft button covers both Entra and Azure subscriptions, and what access it needs", () => {
    const b = SCAN_BUTTONS.find((x) => x.id === "microsoft")!;
    expect(b.covers).toMatch(/Entra ID.*Azure subscriptions/);
    expect(b.how).toMatch(/Global Reader.*Reader on the subscriptions/);
  });

  it("keeps only the most recent request lines", () => {
    let log: string[] = [];
    for (let i = 0; i < LOG_LIMIT + 50; i++) log = pushLog(log, `line ${i}`);
    expect(log).toHaveLength(LOG_LIMIT);
    expect(log.at(-1)).toBe(`line ${LOG_LIMIT + 49}`);
  });

  it("links CIS benchmarks to the publisher", () => {
    expect(CIS_URL).toBe("https://www.cisecurity.org/cis-benchmarks");
  });

  it("colours Level 1 red, Level 2 yellow and unrated grey", () => {
    expect([priorityTone("P1"), priorityTone("P2"), priorityTone("NR")]).toEqual(["bad", "warn", "muted"]);
    expect([priorityLabel("P1"), priorityLabel("P2"), priorityLabel("NR")]).toEqual(["Level 1", "Level 2", "Not rated"]);
  });

  it("writes run times the same way everywhere", () => {
    expect(fmtRun("2026-12-07T21:34:56+00:00")).toBe("2026-12-07 21:34 UTC");
  });
});
