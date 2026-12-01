import { recordToolCall } from "./telemetry.js";

export async function lookup<T>(name: string, execute: () => Promise<T>) {
  const started = Date.now();
  try {
    const result = await execute();
    recordToolCall(name, "ok", Date.now() - started);
    return result;
  } catch {
    recordToolCall(name, "error", Date.now() - started);
    return { error: "Lookup unavailable. Use another source or try again later." };
  }
}
