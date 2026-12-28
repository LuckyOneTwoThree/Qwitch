import readline from "node:readline";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import crypto from "node:crypto";

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });

/// 用 end 回调退出：直接 process.exit 会在管道背压时截断尚未刷出的响应/终帧。
function finish(code) {
  process.stdout.end(() => process.exit(code));
}

function reply(id, result) {
  process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id, result }) + "\n");
  finish(0);
}

function reject(id, code, message) {
  process.stdout.write(
    JSON.stringify({ jsonrpc: "2.0", id, error: { code, message } }) + "\n"
  );
  finish(1);
}

function tokenCredential(toolId, accessToken) {
  const uid = "codex-" + crypto.createHash("sha256").update(accessToken).digest("hex").slice(0, 16);
  return {
    tool_id: toolId,
    uid,
    display_name: null,
    display_email: null,
    payload: {
      kind: "token",
      access_token: accessToken,
      refresh_token: null,
      expires_at: null,
      extra: {},
    },
  };
}

function readLocalAccessToken() {
  // Codex CLI 的订阅凭据默认在 ~/.codex/auth.json；CODEX_HOME 可覆盖根目录。
  const root = process.env.CODEX_HOME || path.join(os.homedir(), ".codex");
  let raw;
  try {
    raw = fs.readFileSync(path.join(root, "auth.json"), "utf8");
  } catch {
    return null;
  }
  try {
    const auth = JSON.parse(raw);
    return (
      auth?.tokens?.access_token ??
      auth?.OPENAI_API_KEY ??
      auth?.openaiApiKey ??
      null
    );
  } catch {
    return null;
  }
}

function formatError(err) {
  const parts = [];
  let cur = err;
  while (cur && parts.length < 6) {
    const msg = cur instanceof Error ? cur.message || String(cur) : String(cur);
    if (msg && parts[parts.length - 1] !== msg) parts.push(msg);
    cur = cur && typeof cur === "object" ? cur.cause : null;
  }
  return parts.join(": ") || String(err);
}

rl.on("line", async (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  let req;
  try {
    req = JSON.parse(trimmed);
  } catch {
    return;
  }
  const toolId = "codex_sub_demo";

  if (req.method === "discover_models") {
    reply(req.id, [
      {
        id: "gpt-5.4",
        displayName: "GPT-5.4",
        vendorWireId: "gpt-5.4",
        family: "GPT",
        source: "live",
      },
      {
        id: "gpt-5.3-codex",
        displayName: "GPT-5.3-Codex",
        vendorWireId: "gpt-5.3-codex",
        family: "GPT",
        source: "live",
      },
    ]);
    return;
  }

  if (req.method === "account.parseToken") {
    const token = String(req.params?.rawInput ?? "").trim();
    if (!token) {
      reject(req.id, "invalid_input", "缺少 Codex accessToken");
      return;
    }
    reply(req.id, tokenCredential(toolId, token));
    return;
  }

  if (req.method === "account.importLocal") {
    const token = readLocalAccessToken();
    if (!token) {
      reject(req.id, "client_not_found", "未找到 ~/.codex/auth.json 中的 Codex 凭据");
      return;
    }
    reply(req.id, tokenCredential(toolId, token));
    return;
  }

  if (req.method === "account.fetchProfile") {
    reply(req.id, {});
    return;
  }

  if (req.method === "invoke_stream") {
    const token =
      req.params?.credential?.payload?.access_token ??
      req.params?.credential?.payload?.accessToken ??
      "";
    if (!token) {
      process.stdout.write(
        JSON.stringify({ event: "error", code: "auth_expired", message: "缺少 Codex accessToken" }) +
          "\n"
      );
      finish(1);
      return;
    }

    try {
      const resp = await fetch("https://chatgpt.com/backend-api/codex/responses", {
        method: "POST",
        headers: {
          Authorization: `Bearer ${token}`,
          "Content-Type": "application/json",
          Accept: "text/event-stream",
        },
        body: JSON.stringify(req.params.body),
      });
      process.stdout.write(
        JSON.stringify({
          event: "head",
          status: resp.status,
          headers: { "content-type": resp.headers.get("content-type") ?? "text/event-stream" },
        }) + "\n"
      );
      const reader = resp.body?.getReader();
      if (reader) {
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          process.stdout.write(
            JSON.stringify({
              event: "chunk",
              dataBase64: Buffer.from(value).toString("base64"),
            }) + "\n"
          );
        }
      }
      process.stdout.write(JSON.stringify({ event: "done" }) + "\n");
      finish(0);
    } catch (err) {
      process.stdout.write(
        JSON.stringify({ event: "error", code: "network_error", message: formatError(err) }) + "\n"
      );
      finish(1);
    }
    return;
  }

  // 未实现的方法必须显式返回错误，避免内核等待到超时。
  reject(req.id, "unsupported_capability", `unsupported method ${req.method}`);
});
