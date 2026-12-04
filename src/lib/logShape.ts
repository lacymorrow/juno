/**
 * What a value is, for a log line that must not carry what it holds.
 *
 * Every `console.*` call now reaches ~/Library/Logs/Juno — `forwardLogs` sends
 * it to Rust's `frontend_log`, which keeps the file for a week, and only token
 * shapes are scrubbed on the way — so a whole event payload in a log line is a whole event payload on
 * disk. Several of Juno's payloads are not safe to put there: an MCP server
 * config holds tokens in `environment_variables` and `args`, a tool approval
 * holds file content and shell commands, a submitted message holds what the
 * user said (LAC-9338).
 *
 * Where the payload's type is known, name the safe fields instead and skip
 * this. It is for the `any` and untyped ones, where there is no way to tell
 * which fields are safe.
 *
 * Keys are named, values never are: a key called
 * `GITHUB_PERSONAL_ACCESS_TOKEN` is the shape, its value is the token.
 * Nothing recurses and no value is read, so a nested secret cannot reach the
 * output through a deeper object. Strings and arrays report their size,
 * because an empty one and a full one are different bugs; numbers and
 * booleans report only their type, since a caller that knows a field is a
 * number can log the number itself.
 */
export function shapeOf(value: unknown): string {
  if (value === null) return "null";
  if (value === undefined) return "undefined";
  if (Array.isArray(value)) return `array(${value.length})`;
  if (value instanceof Error) return `Error(${value.name})`;
  if (typeof value === "string") return `string(${value.length})`;
  if (typeof value === "object") {
    const keys = Object.keys(value);
    return keys.length === 0 ? "{}" : `{${keys.join(",")}}`;
  }
  return typeof value;
}
