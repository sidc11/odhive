// End-to-end test runs on a real Odoo (M19): a small test addon with a
// passing, a failing and an erroring test plus a class whose `setUpClass`
// raises, run through `POST /projects/{p}/test-runs` on a fresh shallow clone
// of one series. The per-test results OdHive reads from Odoo's log must add
// up to the summary Odoo prints itself (exit criterion 1), re-run failed must
// ask Odoo for only those tests, and every run copy must be dropped.
// Environment: see harness.ts. PostgreSQL is checked with `psql` (argument
// vector, no shell), as the role libpq finds by default.
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test } from "@playwright/test";
import type { components } from "../../src/lib/api/schema";
import {
  type Job,
  MINUTE,
  processesOf,
  type Project,
  requireRealOdoo,
  startService,
} from "./harness";

type RunRecord = components["schemas"]["RunRecord"];
type TestResults = components["schemas"]["TestResults"];
type TestResult = components["schemas"]["TestResult"];

const PROJECT = "tested";
const MODULE = "odhive_e2e_tests";

requireRealOdoo();

/** The test addon: no data, only tests. */
function writeModule(addons: string): void {
  const dir = join(addons, MODULE);
  mkdirSync(join(dir, "tests"), { recursive: true });
  writeFileSync(join(dir, "__init__.py"), "");
  writeFileSync(
    join(dir, "__manifest__.py"),
    `{'name': 'OdHive e2e tests', 'version': '1.0', 'depends': ['base'], 'license': 'LGPL-3'}\n`,
  );
  writeFileSync(
    join(dir, "tests/__init__.py"),
    "from . import test_outcomes\n",
  );
  writeFileSync(
    join(dir, "tests/test_outcomes.py"),
    `from odoo.tests.common import TransactionCase


class TestOutcomes(TransactionCase):

    def test_pass(self):
        self.assertTrue(self.env['res.partner'].search_count([]) >= 0)

    def test_fail(self):
        self.assertEqual(1, 2)

    def test_error(self):
        raise ValueError('odhive e2e error')


class TestBrokenSetup(TransactionCase):

    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        raise RuntimeError('odhive e2e set-up error')

    def test_never_runs(self):
        pass
`,
  );
}

/** Names of the test databases (template or run copy) left on the server. */
function testDatabases(): string[] {
  const out = execFileSync(
    "psql",
    [
      "-X",
      "-A",
      "-t",
      "-d",
      "postgres",
      "-c",
      "SELECT datname FROM pg_database WHERE datname LIKE 'odhive\\_t%'",
    ],
    {
      encoding: "utf8",
    },
  );
  return out
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);
}

test("test runs on a real Odoo: results match its summary, re-run failed, copies dropped", async () => {
  test.setTimeout(90 * MINUTE);

  const python = process.env.ODHIVE_REAL_PYTHON || undefined;
  const service = await startService();
  const { api, job } = service;

  /** Starts a run, waits for its job and returns the run with its results. */
  async function run(
    scope: components["schemas"]["Scope"],
  ): Promise<{ record: RunRecord; results: TestResults }> {
    const done = await job(
      await api<Job>("POST", `/projects/${PROJECT}/test-runs`, {
        scope,
        timeout_secs: 1800,
      }),
      40 * MINUTE,
    );
    if (done.result?.kind !== "test_run")
      throw new Error(
        `test run job without a run: ${JSON.stringify(done.result)}`,
      );
    const record = await api<RunRecord>(
      "GET",
      `/projects/${PROJECT}/test-runs/${done.result.run.id}`,
    );
    const results = await api<TestResults>(
      "GET",
      `/projects/${PROJECT}/test-runs/${record.id}/results`,
    );
    return { record, results };
  }

  /** Each result as `Class.method status`, in log order. */
  const outcomes = (tests: TestResult[]): string[] =>
    tests.map((t) => `${t.class}.${t.method} ${t.status}`);

  try {
    const source = await test.step("register the Community source", () =>
      service.source());

    const project =
      await test.step("create the project with the test addon", async () => {
        const created = await api<Project>("POST", "/projects", {
          name: PROJECT,
          community: source.id,
          python,
        });
        writeModule(join(created.path, "addons"));
        return created;
      });

    await test.step("set up the venv and install requirements", async () => {
      await job(
        await api<Job>("POST", `/projects/${PROJECT}/setup`, { python }),
        30 * MINUTE,
      );
    });

    const before = testDatabases();

    const first =
      await test.step("run the module: per-test results add up to Odoo’s summary", async () => {
        const { record, results } = await run({
          kind: "module",
          module: MODULE,
        });
        const log = await api<Blob>(
          "GET",
          `/projects/${PROJECT}/test-runs/${record.id}/log`,
        );
        const text = await log.text();
        expect(record.status, text.slice(-4000)).toBe("failed");
        expect(record.modules).toEqual([MODULE]);
        expect(record.spec).toBe(`/${MODULE}`);
        // Odoo's own words, as printed at the end of the run.
        expect(text).toMatch(
          /1 failed, 2 error\(s\) of 3 tests when loading database/,
        );
        expect(record.summary).toEqual({ failed: 1, errors: 2, total: 3 });
        expect(results.summary).toEqual(record.summary);
        // Exit criterion 1: what OdHive read test by test is what Odoo counted.
        const summary = record.summary ?? { failed: -1, errors: -1, total: -1 };
        expect(results.counts).toMatchObject({
          failed: summary.failed,
          errors: summary.errors,
          total: summary.total,
        });
        expect(record.counts).toEqual(results.counts);
        expect(results.counts).toMatchObject({
          passed: 1,
          skipped: 0,
          unfinished: 0,
        });
        expect(outcomes(results.tests).sort()).toEqual(
          [
            "TestBrokenSetup.setUpClass error",
            "TestOutcomes.test_error error",
            "TestOutcomes.test_fail failed",
            "TestOutcomes.test_pass passed",
          ].sort(),
        );
        for (const t of results.tests) {
          expect(t.module, `${t.class}.${t.method}`).toBe(MODULE);
          expect(t.fixture ?? false).toBe(t.method === "setUpClass");
          if (t.status === "passed") {
            expect(t.failures ?? []).toEqual([]);
            continue;
          }
          const failures = t.failures ?? [];
          expect(failures.length, `${t.class}.${t.method}`).toBe(1);
          for (const failure of failures) {
            expect(failure.kind).toBe(t.status === "failed" ? "fail" : "error");
            expect(failure.traceback).not.toBe("");
            // The frame in the addon's test file, so the editor link opens it.
            expect(
              failure.locations.some((l) =>
                l.path.endsWith(`${MODULE}/tests/test_outcomes.py`),
              ),
            ).toBe(true);
          }
        }
        const message = (name: string) =>
          results.tests.find((t) => t.method === name)?.failures?.[0]
            ?.message ?? "";
        expect(message("test_fail")).toContain("AssertionError");
        expect(message("test_error")).toContain("odhive e2e error");
        expect(message("setUpClass")).toContain("odhive e2e set-up error");
        return record;
      });

    await test.step("re-run failed: Odoo runs only the failed tests and the broken class", async () => {
      const { record, results } = await run({ kind: "failed" });
      expect(record.scope).toEqual({ kind: "failed", run: first.id });
      const filters = record.spec.split(",").sort();
      expect(filters).toEqual(
        [
          `/${MODULE}:TestBrokenSetup`,
          `/${MODULE}:TestOutcomes.test_error`,
          `/${MODULE}:TestOutcomes.test_fail`,
        ].sort(),
      );
      expect(record.status).toBe("failed");
      // test_pass is not run again: two tests, the same failures as before.
      expect(record.summary).toEqual({ failed: 1, errors: 2, total: 2 });
      expect(results.counts).toMatchObject({
        failed: 1,
        errors: 2,
        total: 2,
        passed: 0,
      });
      expect(outcomes(results.tests)).not.toContain(
        "TestOutcomes.test_pass passed",
      );
    });

    await test.step("both runs are listed, newest first, and their copies are gone", async () => {
      const runs = await api<RunRecord[]>(
        "GET",
        `/projects/${PROJECT}/test-runs`,
      );
      expect(runs.map((r) => r.status)).toEqual(["failed", "failed"]);
      expect(runs[1]?.id).toBe(first.id);
      const left = testDatabases().filter((d) => !before.includes(d));
      // Only the template with the dependencies stays, for the next run.
      expect(
        left.every((d) => d.startsWith("odhive_tbase_")),
        left.join(" "),
      ).toBe(true);
      expect(left.length).toBeLessThanOrEqual(1);
      for (const r of runs) expect(left).not.toContain(r.database);
    });

    await test.step("no odoo-bin left behind", async () => {
      expect(processesOf(project.path, new Set())).toEqual([]);
    });
  } finally {
    await service.close();
  }
});
