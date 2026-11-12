// The live data every screen reads, polled while signed in and visible: /status (ETag, so
// an unchanged answer costs little), /config and the traffic summary.

import { poll, type Poll } from "./poll.svelte";
import type { ConfigState, Status, Summary } from "./types";

let statusPoll: Poll<Status> | null = null;
let configPoll: Poll<ConfigState> | null = null;
let summaryPoll: Poll<Summary> | null = null;

export function stopLive(): void {
  statusPoll?.stop();
  configPoll?.stop();
  summaryPoll?.stop();
  statusPoll = configPoll = summaryPoll = null;
}

export function status(): Poll<Status> {
  return (statusPoll ??= poll<Status>(() => "/api/v1/status", 5000));
}

export function config(): Poll<ConfigState> {
  return (configPoll ??= poll<ConfigState>(() => "/api/v1/config", 10000));
}

export function summary(): Poll<Summary> {
  return (summaryPoll ??= poll<Summary>(() => "/api/v1/metrics/summary", 10000));
}
