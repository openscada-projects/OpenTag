/** opentag stream script API (spike draft; the real one is the core worker's RFC 0003). */

/** The last value read for a tag. */
interface Tag {
  /** Tag name, e.g. "Tank1/Level_pct". */
  readonly name: string;
  /** Device id the tag belongs to. */
  readonly device: string;
  /** Scaled value; null when the tag was never read. */
  readonly value: number | string | boolean | null;
  /** OPC-style quality of the last read. */
  readonly quality: "good" | "uncertain" | "bad";
  /** Source timestamp (ISO 8601) of the last read. */
  readonly ts: string;
}

/** What fired the script. */
interface Trigger {
  readonly kind: "interval" | "change" | "event";
  /** ISO 8601 time the trigger fired. */
  readonly ts: string;
  /** The tags that changed, for kind "change". */
  readonly changed: readonly string[];
}

/** The tags the stream selected, by name. */
declare const tags: { readonly [name: string]: Tag };
/** What fired this run. */
declare const trigger: Trigger;
/** Read one selected tag; throws when the name is not selected. */
declare function tag(name: string): Tag;
/**
 * Hand a payload to the sink. Call once per run; the second call replaces the first.
 * @param payload any JSON-serialisable value
 * @param options `key` is the message key / partition key, `topic` overrides the sink topic.
 */
declare function emit(payload: unknown, options?: { key?: string; topic?: string }): void;
/** Skip this run: nothing is sent. */
declare function skip(reason?: string): void;
/** Write a line to the stream's log (shown in the test run). */
declare function log(message: string, ...args: unknown[]): void;
