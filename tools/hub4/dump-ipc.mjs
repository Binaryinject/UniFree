#!/usr/bin/env node
// UniFree — Unity Hub 4.x LocalIPC 协议帧抓取（命名管道中间人）
//
// Hub 连 `\\.\pipe\Unity-LicenseClient-<user>` 问许可，client 在那根管道上应答。
// 同一时刻只能有一个监听者，所以这里：
//
//   1. 用 `--namedPipe Unity-LicenseClient-<user>-real` 启动补丁版 client（监听 -real）
//   2. 代理监听原名，把连接原样转发到 -real
//   3. 双向 dump 原始字节（JSONL：时间 / 方向 / 长度 / hex / ascii）
//
//   node tools/hub4/dump-ipc.mjs
//
// 抓到的帧写入 %APPDATA%\UnityHub\ipc-dump.log
import net from "node:net";
import fs from "node:fs";
import path from "node:path";
import { spawn } from "node:child_process";

const user = process.env.USERNAME ?? "user";
const BASE = `Unity-LicenseClient-${user}`;
const REAL = `${BASE}-real`;
const BASE_NOTIFY = `${BASE}-notifications`;
const REAL_NOTIFY = `${REAL}-notifications`;

const appDataHub = path.join(process.env.APPDATA ?? "", "UnityHub");
const patchedExe = path.join(appDataHub, "patched-client", "Unity.Licensing.Client.exe");
const logPath = path.join(appDataHub, "ipc-dump.log");

const args = process.argv.slice(2);
const noClient = args.includes("--no-client");
const preview = 8192;

function dump(dir, buf) {
  if (!buf || buf.length === 0) return;
  const slice = buf.subarray(0, preview);
  const rec = {
    t: new Date().toISOString(),
    dir,
    len: buf.length,
    ascii: slice.toString("latin1").replace(/[^\x20-\x7e]/g, "."),
    tailHex: buf.subarray(Math.max(0, buf.length - 8)).toString("hex"),
    truncated: buf.length > preview,
  };
  try {
    fs.appendFileSync(logPath, JSON.stringify(rec) + "\n");
  } catch {}
}

function makeProxy(listenName, targetName, label) {
  const server = net.createServer((sock) => {
    const up = net.connect(`\\\\.\\pipe\\${targetName}`);
    up.on("error", (e) => {
      dump(`${label} ERR`, Buffer.from(`upstream: ${e.message}`));
      sock.destroy();
    });
    sock.on("error", () => up.destroy());
    sock.on("data", (d) => {
      dump(`${label} C>S`, d);
      up.write(d);
    });
    up.on("data", (d) => {
      dump(`${label} S>C`, d);
      sock.write(d);
    });
    sock.on("close", () => up.destroy());
    up.on("close", () => sock.destroy());
  });
  server.on("error", (e) => console.error(`listen ${listenName} failed: ${e.message}`));
  server.listen(`\\\\.\\pipe\\${listenName}`, () => console.log(`[proxy] ${listenName} -> ${targetName}`));
  return server;
}

fs.writeFileSync(logPath, "");
console.log(`[dump] ${logPath}`);

let child = null;
if (!noClient) {
  if (!fs.existsSync(patchedExe)) {
    console.error(`找不到补丁 client: ${patchedExe}`);
    process.exit(1);
  }
  console.log(`[client] ${patchedExe} --namedPipe ${REAL}`);
  child = spawn(
    patchedExe,
    ["--namedPipe", REAL, "--cloudEnvironment", "production"],
    { cwd: path.dirname(patchedExe), windowsHide: true, stdio: "ignore", detached: false }
  );
  child.on("exit", (code) => console.log(`[client] exited ${code}`));
}

setTimeout(() => {
  makeProxy(BASE, REAL, "api");
  makeProxy(BASE_NOTIFY, REAL_NOTIFY, "notify");
  console.log(`[ready] 启动 Unity Hub，帧会写进 ${logPath}`);
}, 2500);

function shutdown() {
  if (child && child.pid) {
    try {
      process.kill(child.pid);
    } catch {}
  }
  process.exit(0);
}
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
