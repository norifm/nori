/** A worker failure or a session error report. */
export type Failure = {
  kind: string;
  detail?: string | null;
  failureKind?: string;
  status?: number;
  apiCode?: number;
  /** The profile that did not open, by its name: the page shows it with Try Again. */
  unopened?: string;
};

export class RpcError extends Error {
  constructor(readonly failure: Failure) {
    super(failure.detail || "The worker call failed");
  }
}

/** Reads a failure report, or wraps a message from an older-style Rust export. */
export function failure(error: unknown): Failure {
  if (error instanceof RpcError) return error.failure;
  if (typeof error === "object" && error !== null && "kind" in error && typeof error.kind === "string") {
    return error as Failure;
  }
  return { kind: "other", detail: typeof error === "string" ? error : undefined };
}
