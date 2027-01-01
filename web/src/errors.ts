import { unpack } from "./records";

/** The network, playback, picture and Jam failures the worker can report. */
export type Failure = { detail?: string | null; unopened?: string } & (
  | { kind: "transport"; failureKind: "Metered" | "UnknownHost" | "Connect" | "NoRoute" | "Timeout" | "Interrupted" | "Tls" | "Cleartext" | "ProxyUnreachable" | "ProxyLogin" | "ProxyNoRoute" | "Io" | "Other" }
  | { kind: "picture"; failureKind: "TooLarge" | "Unreadable" | "NotKept" }
  | { kind: "http"; status: number }
  | { kind: "api"; apiCode: number }
  | { kind: "playlistReadOnly" | "playlistChanged" | "libraryUnconfirmed" | "parse" | "storage" | "localScan" | "repairing" | "noProvider" }
  | { kind: "output" | "network" | "source" | "audio" | "missingFile" | "signIn" | "blocked" | "other" }
  | { kind: "remoteOff" | "noSyncServer" | "invalidInvite" | "browserLan" | "localJam" }
);

export class RpcError extends Error {
  constructor(readonly failure: Failure) {
    super(failure.detail || "The worker call failed");
  }
}

/** Reads a failure report, packed or already read, or wraps a plain message. */
export function failure(error: unknown): Failure {
  if (error instanceof Uint8Array) return unpack<Failure>(error);
  if (error instanceof RpcError) return error.failure;
  if (typeof error === "object" && error !== null && "kind" in error && typeof error.kind === "string") {
    return error as Failure;
  }
  return { kind: "other", detail: typeof error === "string" ? error : undefined };
}
