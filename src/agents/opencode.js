import { execFile } from "node:child_process";

export default {
  id: "eclipsectl",
  async setup(ctx) {
    const registration = await ctx.permission.hook("evaluate", async (event) => {
      if (event.action !== "read" && event.action !== "shell") return;

      const field = event.action === "read" ? "paths" : "commands";
      const input = JSON.stringify({
        tool_name: event.action,
        tool_input: { [field]: event.resources },
      });
      const result = await new Promise((resolve) => {
        const child = execFile(
          "eclipsectl",
          ["agent", "check-hook"],
          { timeout: 10000, windowsHide: true },
          (error, _stdout, stderr) => resolve({ code: error ? error.code : 0, stderr }),
        );
        // A child that cannot start may close stdin before reading the payload.
        child.stdin.on("error", () => {});
        child.stdin.end(input);
      });
      if (result.code === 2) {
        event.effect = "deny";
        event.message = result.stderr.trim();
      } else if (result.code !== 0) {
        console.warn("The eclipsectl hook could not run. Check eclipsectl on PATH.");
      }
    });
    return () => registration.dispose();
  },
};
