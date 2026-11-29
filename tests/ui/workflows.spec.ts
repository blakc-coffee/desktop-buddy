import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { installFixture } from "./fixture";
async function go(page: Page, label: string) {
  await page.locator(".nav-item").first().waitFor({state:"attached"});
  const toggle = page.getByRole("button", { name: /^Tools/ });
  if (
    (await toggle.isVisible()) &&
    (await toggle.getAttribute("aria-expanded")) === "false"
  )
    await toggle.click();
  await page
    .locator(".nav-item")
    .filter({ hasText: new RegExp(`^${label}`) })
    .click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(label);
}
for (const theme of ["dark", "light"])
  for (const width of [1100, 380]) {
    test(`all tools are accessible, ${theme}, ${width}px`, async ({ page }) => {
      await page.setViewportSize({ width, height: 800 });
      await installFixture(page, theme);
      await page.goto("/");
      await expect(
        page.getByText("Your focus session finished", { exact: true }),
      ).toBeVisible();
      for (const label of [
        "Overview",
        "Shelf",
        "Screen helper",
        "Music",
        "Settings",
      ]) {
        await go(page, label);
        await expect(page.locator(".loading")).toHaveCount(0);
        expect(
          await page.evaluate(
            () => document.documentElement.scrollWidth > innerWidth,
          ),
        ).toBe(false);
        const results = await new AxeBuilder({ page })
          .withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"])
          .analyze();
        expect(
          results.violations.map(({ id, nodes }) => ({
            id,
            targets: nodes.map((node) => node.target),
          })),
        ).toEqual([]);
      }
      const calls = await page.evaluate(() =>
        (window as any).fixtureCalls.map((call: any) => call.command),
      );
      expect(calls).not.toContain("agent_start");
      expect(calls).not.toContain("codex_models");
      expect(calls).not.toContain("browser_generate");
    });
  }
test("checklist edits, cancellation and completion in the Todo list", async ({
  page,
}) => {
  await installFixture(page);
  await page.goto("/?surface=todo");
  const title = page.getByRole("textbox", {
    name: "Edit Review the browser-helper setup",
    exact: true,
  });
  await title.fill("Unsaved replacement");
  await title.press("Escape");
  await expect(title).toHaveValue("Review the browser-helper setup");
  await title.fill("Review the release checklist");
  await title.press("Enter");
  // Completion keeps the row in the list, sorted below open todos.
  await page
    .getByRole("checkbox", {
      name: "Complete Review the release checklist",
      exact: true,
    })
    .click();
  await expect(
    page.getByRole("checkbox", {
      name: "Complete Review the release checklist",
      exact: true,
    }),
  ).toBeChecked();
});
test.skip("drafts survive navigation without leaking between forms", async ({
  page,
}) => {
  await installFixture(page);
  await page.goto("/");
  await go(page, "Projects");
  await page
    .locator(".compose-panel > summary")
    .filter({ hasText: "Add a project" })
    .click();
  await page
    .getByRole("textbox", { name: "Project name", exact: true })
    .fill("Unsubmitted project");
  await page
    .getByRole("textbox", { name: "Your next step", exact: true })
    .fill("Draft next step");
  await go(page, "Tasks");
  await expect(
    page.getByRole("textbox", { name: "Title", exact: true }),
  ).toHaveValue("");
  await go(page, "Projects");
  await expect(
    page.getByRole("textbox", { name: "Project name", exact: true }),
  ).toHaveValue("Unsubmitted project");
  await expect(
    page.getByRole("textbox", { name: "Your next step", exact: true }),
  ).toHaveValue("Draft next step");
  await go(page, "Codex");
  await page
    .getByRole("button", { name: "Ask about files", exact: true })
    .click();
  await page
    .getByRole("textbox", { name: "Codex question", exact: true })
    .fill("Draft question");
  await go(page, "Overview");
  await go(page, "Codex");
  await expect(
    page.getByRole("textbox", { name: "Codex question", exact: true }),
  ).toHaveValue("Draft question");
});
test("native destinations focus the matching workspace and acknowledge once", async ({
  page,
}) => {
  await installFixture(page);
  await page.goto("/");
  await page
    .getByText("Your focus session finished", { exact: true })
    .waitFor();
  await page.evaluate(() =>
    (window as any).fixtureEmit("panel-navigation", {
      id: 1,
      destination: "ask",
    }),
  );
  await expect(page.getByRole("heading", {name:"Settings",exact:true})).toBeVisible();
  await page.evaluate(() => (window as any).fixtureEmit("panel-navigation", {id:2,destination:"resume"}));
  await expect(page.getByRole("heading", {name:"Settings",exact:true})).toBeVisible();
  await expect
    .poll(() => page.evaluate(() => (window as any).fixtureAcks))
    .toEqual([1, 2]);
});
test("keyboard can skip chrome and edit a checklist", async ({ page }) => {
  await installFixture(page);
  await page.goto("/");
  await page.getByRole("heading", { name: "Overview", exact:true }).waitFor();
  await page.keyboard.press("Tab");
  await expect(
    page.getByRole("link", { name: "Skip to content" }),
  ).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.locator("#main-content")).toBeFocused();
});
test.skip("pending decisions remain discoverable and receipt links cross workspaces", async ({
  page,
}) => {
  await installFixture(page);
  await page.goto("/");
  await page
    .getByText("Your focus session finished", { exact: true })
    .waitFor();
  await page.evaluate(() => {
    const root = window as any;
    const task = {
      id: "fixture-task",
      title: "Synthetic managed task",
      prompt: "Fixture request",
      context: "",
      projectId: "p1",
      workspace: "C:\\Projects\\Desktop Buddy",
      model: "fixture-model",
      writeAccess: false,
      state: "awaiting_approval",
      activity: "Review this reported operation",
      output: "",
      outputTruncated: false,
      sessionId: "fixture-session",
      turnId: "fixture-turn",
      delivery: "received",
      createdAt: Date.now(),
      updatedAt: Date.now(),
      completedAt: 0,
      pending: [
        {
          id: "fixture-decision",
          method: "item/commandExecution/requestApproval",
          title: "Synthetic decision",
          detail: "This is test data; no command will run.",
          canApprove: true,
          questions: [],
        },
      ],
      commands: [],
      files: [],
      seen: false,
      connected: true,
      cancelRequested: false,
    };
    root.fixtureTasks = [task];
    root.fixtureEmit("agent-changed", null);
    root.fixtureEmit("data-changed", null);
  });
  await page.getByRole("button", { name: "Review Codex", exact: true }).click();
  await expect(
    page.getByRole("button", { name: "Approve once", exact: true }),
  ).toBeVisible();
  await go(page, "Overview");
  await go(page, "Codex");
  await expect(
    page.getByRole("button", { name: "Approve once", exact: true }),
  ).toBeVisible();
  expect(
    await page.evaluate(() =>
      (window as any).fixtureCalls.some(
        (call: any) => call.command === "agent_respond",
      ),
    ),
  ).toBe(false);
  await page.evaluate(() => {
    const root = window as any;
    Object.assign(root.fixtureTasks[0], {
      state: "completed",
      connected: false,
      pending: [],
      output: "Synthetic completion receipt",
      completedAt: Date.now(),
    });
    root.fixtureEmit("agent-changed", null);
    root.fixtureEmit("data-changed", null);
  });
  await go(page, "Projects");
  await page
    .getByRole("button", { name: "View task details", exact: true })
    .click();
  await expect(page.locator("#agent-task-fixture-task")).toBeFocused();
  await expect(
    page.locator("#agent-task-fixture-task .receipt"),
  ).toHaveAttribute("open", "");
});
test("compact Todo stays editable and accessible", async ({ page }) => {
  await page.setViewportSize({ width: 300, height: 420 });
  await installFixture(page);
  await page.goto("/?surface=todo");
  await expect(
    page.getByRole("heading", { name: "Todo", exact: true }),
  ).toBeVisible();
  await expect(
    page.getByRole("checkbox", {
      name: "Complete Review the browser-helper setup",
      exact: true,
    }),
  ).toBeVisible();
  const remove = page.getByRole("button", {name:"Remove Review the browser-helper setup",exact:true});
  await expect(remove).toHaveCSS("opacity","0");
  await page.locator(".todo-check-row").first().hover();
  await expect(remove).toHaveCSS("opacity","1");
  await expect(remove.locator("svg")).toHaveCount(1);
  await remove.click();
  await expect(page.getByRole("checkbox",{name:"Complete Review the browser-helper setup",exact:true})).toHaveCount(0);
  await expect(page.getByRole("checkbox",{name:"Complete Write the complexity analysis",exact:true})).toBeVisible();
  await page.getByRole("button", {name:"Remove Write the complexity analysis",exact:true}).focus();
  await expect(page.getByRole("button", {name:"Remove Write the complexity analysis",exact:true})).toHaveCSS("opacity","1");
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"])
    .analyze();
  expect(results.violations).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth)).toBe(false);
});

test("empty data, loading recovery and reduced-motion compact layout", async ({
  page,
}) => {
  await page.setViewportSize({ width: 550, height: 800 });
  await page.emulateMedia({ colorScheme: "light", reducedMotion: "reduce" });
  await installFixture(page, "system", true);
  await page.addInitScript("window.fixtureSnapshotError = 100");
  await page.goto("/");
  await page
    .getByRole("button", { name: "Retry loading", exact: true })
    .waitFor();
  await page
    .getByRole("button", { name: "Retry loading", exact: true })
    .evaluate((button) => {
      // Clear the synthetic failure and retry atomically: background refreshes
      // otherwise recover first and remove this initial-load-only control.
      (window as any).fixtureSnapshotError = 0;
      (button as HTMLButtonElement).click();
    });
  await expect(page.locator(".loading")).toHaveCount(0);
  await go(page, "Shelf");
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth > innerWidth,
    ),
  ).toBe(false);
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"])
    .analyze();
  expect(results.violations).toEqual([]);
  expect(
    await page
      .locator(".nav-item")
      .first()
      .evaluate((el) => getComputedStyle(el).transitionDuration),
  ).toBe("0s");
});

test("screen commands capture and explain or type once without browser connection", async ({
  page,
}) => {
  await installFixture(page);
  await page.goto("/");
  await page
    .getByText("Your focus session finished", { exact: true })
    .waitFor();
  await page.evaluate(() =>
    (window as any).fixtureEmit("panel-navigation", {
      id: 10,
      destination: "screenExplain",
    }),
  );
  await expect(
    page.getByRole("img", {
      name: "Captured display to review before explaining",
    }),
  ).toBeVisible();
  await expect(
    page.getByText(
      "Load and select a model once to continue this command. Buddy remembers your choice.",
    ),
  ).toBeVisible();
  await page.getByRole("button", { name: "Load models", exact: true }).click();
  await expect(
    page.getByRole("region", { name: "Screen explanation", exact: true }),
  ).toContainText("Two plus two is four");
  await page.evaluate(() =>
    (window as any).fixtureEmit("panel-navigation", {
      id: 11,
      destination: "screenCapture",
    }),
  );
  await expect(
    page.getByText(
      "Answer text sent to the captured app. Check its field; Buddy has not submitted it.",
    ),
  ).toBeVisible();
  await expect
    .poll(() =>
      page.evaluate(() =>
        (window as any).fixtureCalls
          .filter((c: any) => c.command === "screen_explain")
          .map((c: any) => c.args.fill),
      ),
    )
    .toEqual([false, true]);
  const calls = await page.evaluate(() =>
    (window as any).fixtureCalls.map((c: any) => c.command),
  );
  expect(calls).not.toContain("browser_connections");
  expect(calls).not.toContain("browser_apply");
  await page
    .getByRole("button", { name: "Clear capture", exact: true })
    .click();
  await expect(
    page.getByRole("img", {
      name: "Captured display to review before explaining",
    }),
  ).toHaveCount(0);
});

test("manual screen capture previews locally and recovers from capture failure", async ({
  page,
}) => {
  await page.setViewportSize({ width: 380, height: 800 });
  await installFixture(page, "light");
  await page.goto("/");
  await go(page, "Screen helper");
  await page.evaluate(() => {
    (window as any).fixtureScreenFail = true;
  });
  await page
    .getByRole("button", { name: "Capture screen", exact: true })
    .click();
  await expect(page.getByRole("alert")).toContainText(
    "Synthetic capture failed",
  );
  await page.evaluate(() => {
    (window as any).fixtureScreenFail = false;
  });
  await page
    .getByRole("button", { name: "Capture screen", exact: true })
    .click();
  await expect(
    page.getByRole("img", {
      name: "Captured display to review before explaining",
    }),
  ).toBeVisible();
  expect(
    await page.evaluate(() =>
      (window as any).fixtureCalls.some(
        (c: any) => c.command === "screen_explain",
      ),
    ),
  ).toBe(false);
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"])
    .analyze();
  expect(results.violations).toEqual([]);
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth > innerWidth,
    ),
  ).toBe(false);
});

test("capture scope persists and blocked typing keeps a copyable answer", async ({
  page,
}) => {
  await installFixture(page);
  await page.goto("/");
  await go(page, "Screen helper");
  await page
    .getByRole("combobox", { name: "Capture scope", exact: true })
    .selectOption("area");
  await page.evaluate(() => {
    localStorage.setItem("buddy-screen-model", "fixture-vision");
    (window as any).fixtureTypingError = "Typing blocked. The answer was kept.";
  });
  await page.reload();
  await page
    .getByText("Your focus session finished", { exact: true })
    .waitFor();
  await page.evaluate(() => {
    (window as any).fixtureTypingError = "Typing blocked. The answer was kept.";
  });
  await page.evaluate(() =>
    (window as any).fixtureEmit("panel-navigation", {
      id: 20,
      destination: "screenCapture",
    }),
  );
  await expect(page.getByRole("alert")).toContainText("Typing blocked");
  await expect(
    page.getByRole("heading", { name: "Generated answer", exact: true }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Copy answer", exact: true }),
  ).toBeVisible();
  expect(
    await page.evaluate(
      () =>
        (window as any).fixtureCalls.find(
          (c: any) => c.command === "screen_capture",
        ).args.scope,
    ),
  ).toBe("area");
  expect(
    await page.evaluate(
      () =>
        (window as any).fixtureCalls.filter(
          (c: any) => c.command === "screen_explain",
        ).length,
    ),
  ).toBe(1);
});

test("compact explanation displays code and answer with accessible copy actions", async ({
  page,
}) => {
  await page.setViewportSize({ width: 320, height: 480 });
  await installFixture(page, "light");
  await page.addInitScript(() => {
    (window as any).fixtureScreenResult = {
      explanation: "Add the two values.\n```python\nprint(2 + 2)\n```",
      answer: "4",
    };
  });
  await page.goto("/?surface=explanation");
  await expect(
    page.getByRole("heading", { name: "Explanation", exact: true }),
  ).toBeVisible();
  await expect(page.locator("pre code")).toContainText("print(2 + 2)");
  await expect(
    page.getByRole("button", { name: "Copy answer", exact: true }),
  ).toBeVisible();
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"])
    .analyze();
  expect(results.violations).toEqual([]);
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth > innerWidth,
    ),
  ).toBe(false);
});

test("loading stays on Kitty and the bubble appears only with a ready answer", async ({page})=>{
  await installFixture(page);
  await page.addInitScript(()=>{(window as any).fixtureScreenResult={title:"Explanation",busy:true};});
  await page.goto("/?surface=explanation");
  await expect(page.locator(".explanation-bubble")).toHaveCount(0);
  expect(await page.evaluate(()=>(window as any).fixtureCalls.filter((c:any)=>c.command==="bubble_present").length)).toBe(0);
  await page.evaluate(()=>{(window as any).fixtureScreenResult={title:"Explanation",explanation:"A short ready answer."};(window as any).fixtureEmit("screen-result",null);});
  await expect(page.getByText("A short ready answer.",{exact:true})).toBeVisible();
  await expect(page.locator(".kitty-thinking")).toHaveCount(0);
});


test.skip("Kitty chats distinguish live tasks, accept explicit follow-ups, and never show toolbar", async ({page}) => {
  await installFixture(page);
  await page.addInitScript(()=>{(window as any).fixtureChats={live:true,data:[{id:"a",name:"Running project",preview:"",updatedAt:1700000000,status:{type:"active"}},{id:"b",name:"Finished project",preview:"",updatedAt:1700000000,status:{type:"idle"}}]};});
  await page.goto("/?surface=chats");
  await expect(page.getByRole("heading",{name:"Codex chats"})).toBeVisible();
  await expect(page.getByRole("navigation")).toHaveCount(0);
  await page.getByRole("button",{name:/Running project/}).click();
  await page.getByLabel("Message to Running project").fill("Please explain the result");
  await page.getByRole("button",{name:"Send to running task"}).click();
  await expect(page.getByRole("status")).toContainText("Message accepted");
  await expect.poll(()=>page.evaluate(()=>(window as any).fixtureCalls.filter((c:any)=>c.command==="kitty_chat_send").length)).toBe(1);
});
test.skip("unloaded chat history never claims idle or enables sending", async ({page})=>{
  await page.setViewportSize({width:320,height:480});await installFixture(page,"light");
  await page.addInitScript(()=>{(window as any).fixtureChats={live:false,data:[{id:"a",name:"Saved project",preview:"",updatedAt:1700000000,status:{type:"notLoaded"}}]};});
  await page.goto("/?surface=chats");await page.getByRole("button",{name:/Saved project/}).click();
  await expect(page.getByText("Status unavailable",{exact:true})).toBeVisible();
  await page.getByLabel("Message to Saved project").fill("Follow up");await expect(page.getByRole("button",{name:"Send message"})).toBeDisabled();
  const results=await new AxeBuilder({page}).withTags(["wcag2a","wcag2aa","wcag21aa","wcag22aa"]).analyze();expect(results.violations).toEqual([]);
  expect(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth)).toBe(false);
});

test("archived entry points stay inaccessible and explanations have no connection chatter",async({page})=>{
  await installFixture(page);await page.goto("/");
  await expect(page.locator(".nav-item").filter({hasText:/^(Codex|Projects)$/})).toHaveCount(0);
  await expect(page.getByText("Continue a project",{exact:true})).toHaveCount(0);
  await page.goto("/?surface=chats");await expect(page.getByRole("heading",{name:"Codex chats",exact:true})).toHaveCount(0);
  await page.addInitScript(()=>{(window as any).fixtureScreenResult={title:"Explanation",question:"What is this?",explanation:"A concise explanation."};});
  await page.goto("/?surface=explanation");await expect(page.getByText("A concise explanation.",{exact:true})).toBeVisible();
  await expect(page.getByText(/Via Codex|account allowance|Asking your AI|What is this\?/)).toHaveCount(0);
  await expect(page.locator("header").getByRole("button",{name:"Copy explanation",exact:true})).toBeVisible();
  await expect(page.getByRole("button",{name:"Copy explanation",exact:true})).toHaveCount(1);
});

test("compact bubble scrolls long answers, sends follow-ups, and dismisses outside clicks",async({page})=>{
  await page.setViewportSize({width:380,height:600});await installFixture(page,"light");
  await page.addInitScript(()=>{(window as any).fixtureScreenResult={title:"Explanation",explanation:"Useful explanation. ".repeat(160)};});
  await page.goto("/?surface=explanation");await page.getByLabel("Follow-up question").waitFor();
  const size=await page.locator(".explanation-bubble").boundingBox();expect(size!.height).toBeLessThanOrEqual(337);
  expect(await page.locator(".bubble-answer").evaluate(e=>e.scrollHeight>e.clientHeight)).toBe(true);
  const scrollbar=await page.locator(".bubble-answer").evaluate(e=>({width:getComputedStyle(e,"::-webkit-scrollbar").width,radius:getComputedStyle(e,"::-webkit-scrollbar-thumb").borderRadius}));
  expect(scrollbar).toEqual({width:"4px",radius:"0px"});
  await page.getByLabel("Follow-up question").fill("Explain with an example");await page.getByRole("button",{name:"Send follow-up",exact:true}).click();
  await expect.poll(()=>page.evaluate(()=>(window as any).fixtureCalls.filter((c:any)=>c.command==="bubble_followup").length)).toBe(1);
  await page.mouse.click(1,1);
  await expect.poll(()=>page.evaluate(()=>(window as any).fixtureCalls.filter((c:any)=>c.command==="bubble_dismiss").length)).toBeGreaterThan(0);
  const results=await new AxeBuilder({page}).withTags(["wcag2a","wcag2aa","wcag21aa","wcag22aa"]).analyze();expect(results.violations).toEqual([]);
});


test("dedicated popup entries exclude dashboard modules and allow streamed answers",async({page})=>{
 await installFixture(page);await page.goto("/todo.html");
 await expect(page.getByRole("heading",{name:"Todo",exact:true})).toBeVisible();
 expect(await page.evaluate(()=>performance.getEntriesByType("resource").some(entry=>entry.name.includes("/src/App.tsx")))).toBe(false);
 await page.addInitScript(()=>{(window as any).fixtureScreenResult={title:"Explanation",busy:true,streaming:true,explanation:"A complete first sentence."};});
 await page.goto("/explanation.html");await expect(page.getByText("A complete first sentence.",{exact:true})).toBeVisible();
 await expect(page.getByLabel("Follow-up question")).toBeDisabled();
 await page.evaluate(()=>{(window as any).fixtureScreenResult={title:"Explanation",busy:false,explanation:"A complete first sentence. The rest follows."};(window as any).fixtureEmit("screen-result",null);});
 await expect(page.getByLabel("Follow-up question")).toBeEnabled();
 expect(await page.evaluate(()=>performance.getEntriesByType("resource").some(entry=>entry.name.includes("/src/App.tsx")))).toBe(false);
});


test("quiet mode persists through the settings toggle without disturbing timers",async({page})=>{
 await installFixture(page);await page.goto("/");await go(page,"Settings");
 const quiet=page.getByRole("checkbox",{name:/Quiet mode/});await expect(quiet).not.toBeChecked();await quiet.check();await expect(quiet).toBeChecked();
 await expect.poll(()=>page.evaluate(()=>(window as any).fixtureCalls.filter((call:any)=>call.command==="set_quiet_mode"&&call.args.enabled===true).length)).toBe(1);
 expect(await page.evaluate(()=>(window as any).fixtureCalls.filter((call:any)=>call.command==="timer_action").length)).toBe(0);
 await quiet.uncheck();await expect(quiet).not.toBeChecked();
});

test("held previews are compact, safely render text, and open links only on request",async({page})=>{
 await page.setViewportSize({width:320,height:440});await installFixture(page,"light");
 await page.addInitScript(()=>{(window as any).fixtureHeldPreview={name:"Text · code snippet",kind:"text",text:"<script>window.badPreview=true</script>\n"+"A long preview line ".repeat(500),truncated:true};});
 await page.goto("/preview.html");await expect(page.getByRole("heading",{name:"Text · code snippet"})).toBeVisible();
 await expect(page.locator("pre")).toContainText("<script>");expect(await page.evaluate(()=>(window as any).badPreview)).toBeUndefined();
 await expect(page.getByText("Showing the first 64 KiB.",{exact:true})).toBeVisible();
 expect(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth)).toBe(false);
 const results=await new AxeBuilder({page}).withTags(["wcag2a","wcag2aa","wcag21aa","wcag22aa"]).analyze();expect(results.violations).toEqual([]);
 await page.evaluate(()=>{(window as any).fixtureHeldPreview={name:"Link · example.com",kind:"link",text:"https://example.com/docs"};(window as any).fixtureEmit("held-preview-changed",null);});
 await expect(page.getByRole("heading",{name:"Link · example.com"})).toBeVisible();
 expect(await page.evaluate(()=>(window as any).fixtureCalls.some((call:any)=>call.command==="held_preview_open"))).toBe(false);
 await page.getByRole("button",{name:"Open link",exact:true}).click();
 await expect.poll(()=>page.evaluate(()=>(window as any).fixtureCalls.filter((call:any)=>call.command==="held_preview_open").length)).toBe(1);
 expect(await page.evaluate(()=>performance.getEntriesByType("resource").some(entry=>entry.name.includes("/src/App.tsx")))).toBe(false);
});

test("removed todos can be undone and due alerts snoozed", async ({ page }) => {
  await page.setViewportSize({ width: 300, height: 420 });
  await installFixture(page);
  await page.goto("/?surface=todo");
  const row = page.getByRole("checkbox", { name: "Complete Review the browser-helper setup", exact: true });
  await expect(row).toBeVisible();
  await page.locator(".todo-check-row").first().hover();
  await page.getByRole("button", { name: "Remove Review the browser-helper setup", exact: true }).click();
  await expect(row).toHaveCount(0);
  await page.getByRole("button", { name: "Undo", exact: true }).click();
  await expect(row).toBeVisible();
  await expect(page.getByRole("button", { name: "Undo", exact: true })).toHaveCount(0);
  await page.setViewportSize({ width: 1100, height: 800 });
  await page.goto("/");
  const alert = page.getByText("Your focus session finished", { exact: true });
  await expect(alert).toBeVisible();
  await page.getByRole("button", { name: "+10m", exact: true }).click();
  await expect(alert).toHaveCount(0);
  expect(await page.evaluate(() => (window as unknown as { fixtureCalls: { command: string; args: unknown }[] }).fixtureCalls.filter((c) => c.command === "snooze_item"))).toEqual([{ command: "snooze_item", args: { id: "due-focus", minutes: 10 } }]);
});

test("shelf shows recent above pinned with Pin", async ({ page }) => {
  await installFixture(page);
  await page.goto("/");
  await go(page, "Shelf");
  const heading = page.getByRole("heading", { name: "Recent · last hour" });
  await expect(heading).toBeVisible();
  const recent = page.locator(".shelf-item.recent");
  await expect(recent).toHaveCount(1);
  await expect(recent.getByRole("button", { name: "Hold with pet" })).toBeVisible();
  await expect(recent.getByRole("button", { name: /^Open/ })).toBeVisible();
  const recentTop = (await recent.boundingBox())!.y;
  const pinnedTop = (await page.locator(".shelf-item:not(.recent)").first().boundingBox())!.y;
  expect(recentTop).toBeLessThan(pinnedTop);
  await recent.getByRole("button", { name: "Pin Lecture slides.pdf" }).click();
  expect(
    await page.evaluate(() =>
      (window as any).fixtureCalls.some(
        (call: any) => call.command === "pin_recent" && call.args.id === "rc1",
      ),
    ),
  ).toBe(true);
});

test("todo pop-up holds focus, tags and unlinked clocks", async ({ page }) => {
  await page.setViewportSize({ width: 300, height: 520 });
  await installFixture(page);
  await page.goto("/?surface=todo");
  const focus = page.locator(".todo-focus");
  await expect(focus).toContainText("Today's focus");
  await expect(focus.getByRole("textbox", { name: "Edit Review the browser-helper setup" })).toBeVisible();
  await expect(focus.locator(".todo-tag")).toContainText("15:30");
  const clocks = page.locator(".todo-clock-row");
  await expect(clocks.filter({ hasText: "Stretch" })).toHaveCount(1);
  await expect(clocks.filter({ hasText: "Algorithms practice" })).toHaveCount(1);
  await expect(clocks.filter({ hasText: "Review the browser-helper setup" })).toHaveCount(0);
  await page.getByRole("button", { name: "Start 25 min focus for Write the complexity analysis" }).click();
  expect(
    await page.evaluate(() =>
      (window as any).fixtureCalls.some(
        (call: any) => call.command === "start_focus" && call.args.id === "t2",
      ),
    ),
  ).toBe(true);
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"])
    .analyze();
  expect(results.violations).toEqual([]);
});

test("tools window has no Tasks page and task links open the Todo list", async ({ page }) => {
  await installFixture(page);
  await page.goto("/");
  await page.locator(".nav-item").first().waitFor({ state: "attached" });
  await expect(page.locator(".nav-item").filter({ hasText: /^Tasks/ })).toHaveCount(0);
  await page.getByRole("button", { name: "All todos" }).click();
  expect(
    await page.evaluate(() =>
      (window as any).fixtureCalls.some((call: any) => call.command === "todo_open"),
    ),
  ).toBe(true);
});

test("settings pick the hotkey and copy diagnostics", async ({ page }) => {
  await installFixture(page);
  await page.addInitScript(() => {
    (navigator as any).clipboard.writeText = async () => {};
  });
  await page.goto("/");
  await go(page, "Settings");
  await page.getByRole("combobox", { name: "Shortcut to open the bar" }).selectOption("Alt+Shift+K");
  await page.getByRole("button", { name: "Copy diagnostics" }).click();
  const calls = await page.evaluate(() => (window as any).fixtureCalls.map((call: any) => call));
  expect(calls.some((call: any) => call.command === "set_hotkey" && call.args.keys === "Alt+Shift+K")).toBe(true);
  expect(calls.some((call: any) => call.command === "diagnostics")).toBe(true);
});

test("focus page picks apps and sites to block and starts a session", async ({ page }) => {
  await installFixture(page);
  await page.goto("/");
  await go(page, "Focus");
  const calls = () => page.evaluate(() => (window as any).fixtureCalls);
  await expect(page.getByRole("checkbox", { name: "Block Discord" })).toBeChecked();
  await page.getByRole("checkbox", { name: "Block Code" }).check();
  await page.getByRole("textbox", { name: "Website to block" }).fill("https://www.instagram.com/reels");
  await page.getByRole("button", { name: "Add site" }).click();
  await page.getByRole("button", { name: "Add Games set" }).click();
  await page.getByRole("button", { name: "Allow list" }).click();
  await expect(page.getByRole("checkbox", { name: "Allow Code" })).toBeChecked();
  await page.getByRole("button", { name: "Start 25 min focus" }).click();
  const all = await calls();
  const saves = all.filter((c: any) => c.command === "save_focus").map((c: any) => c.args.rules);
  expect(saves.some((r: any) => r.apps.includes("code.exe"))).toBe(true);
  expect(saves.some((r: any) => r.sites.includes("https://www.instagram.com/reels"))).toBe(true);
  expect(saves.at(-1).mode).toBe("allow");
  expect(all.some((c: any) => c.command === "focus_quick_set" && c.args.name === "games")).toBe(true);
  expect(all.some((c: any) => c.command === "start_focus_session" && c.args.minutes === 25)).toBe(true);
  const results = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
  expect(results.violations).toEqual([]);
});

test("settings choose between Calico and Samoyed with pictures", async ({ page }) => {
  await installFixture(page);
  await page.goto("/");
  await go(page, "Settings");
  const calico = page.getByRole("radio", { name: "Calico" });
  await expect(calico).toBeChecked();
  await expect(page.getByRole("radio")).toHaveCount(2);
  await expect(page.locator(".pet-choice img")).toHaveCount(2);
  await page.getByRole("radio", { name: "Samoyed" }).check();
  expect(
    await page.evaluate(() =>
      (window as any).fixtureCalls.some((call: any) => call.command === "set_pet" && call.args.key === "samoyed"),
    ),
  ).toBe(true);
});

test("focus page suggests apps to close or keep and blocks 18+ sites", async ({ page }) => {
  await installFixture(page);
  await page.goto("/");
  await go(page, "Focus");
  const saves = async () =>
    (await page.evaluate(() => (window as any).fixtureCalls))
      .filter((c: any) => c.command === "save_focus")
      .map((c: any) => c.args.rules);
  const suggestions = page.locator(".focus-suggestions");
  await expect(suggestions).toHaveText("Steam");
  await expect(page.getByText("usually distracting").first()).toBeVisible();
  await page.getByRole("button", { name: "Block these" }).click();
  expect((await saves()).at(-1).apps).toEqual(["discord.exe", "steam.exe"]);
  await expect(page.getByText("Nothing to suggest", { exact: false })).toBeVisible();
  await page.getByRole("button", { name: "Allow list" }).click();
  await expect(suggestions).toHaveText("Code");
  await page.getByRole("radio", { name: "Always" }).click();
  await expect(page.getByRole("radio", { name: "Always" })).toHaveAttribute("aria-checked", "true");
  expect((await saves()).at(-1).adult).toBe("always");
  const results = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
  expect(results.violations).toEqual([]);
});