// The playout schedule. Pure: no browser API and no
// clock of its own; `now` is the AudioContext's time in seconds, passed in.
//
// Each packet starts where the one before it ends; after a gap of n in `seq`, n frames later. The
// timeline is anchored again at `now + target` on a `first` packet (and on the very first packet), when a
// start would be before `now` (an underrun) and when it would be more than `max` after `now` (ahead).
// Starts are computed from the anchor, `anchorAt + (seq - anchorSeq) * frame`, so they don't drift.

export type Anchor = "first" | "underrun" | "ahead";

export interface Placement {
  at: number;
  anchored?: Anchor;
}

export interface ScheduleCounts {
  /** Packets placed. */
  played: number;
  /** Anchors because a start would have been in the past. */
  underruns: number;
  /** Anchors other than the very first packet's: `first` mid-stream, `underrun` and `ahead`. */
  reanchors: number;
  /** Missing `seq`s between placed packets. */
  gaps: number;
}

export interface ScheduleOptions {
  /** The lead given at an anchor, in seconds (60 ms). */
  target?: number;
  /** The largest lead kept before anchoring again, in seconds (200 ms). */
  max?: number;
  /** One packet's length, in seconds (20 ms). */
  frame?: number;
}

export function createSchedule({ target = 0.06, max = 0.2, frame = 0.02 }: ScheduleOptions = {}) {
  let lastSeq: bigint | undefined;
  let anchorSeq = 0n;
  let anchorAt = 0;
  const c: ScheduleCounts = { played: 0, underruns: 0, reanchors: 0, gaps: 0 };

  return {
    /** Where the packet `seq` starts, or `undefined` for a `seq` not above the last placed. */
    place(seq: bigint, first: boolean, now: number): Placement | undefined {
      if (lastSeq !== undefined && seq <= lastSeq) return undefined;
      let anchored: Anchor | undefined;
      let at = 0;
      if (lastSeq !== undefined) c.gaps += Number(seq - lastSeq - 1n);
      if (first || lastSeq === undefined) {
        anchored = "first";
      } else {
        at = anchorAt + Number(seq - anchorSeq) * frame;
        if (at < now) anchored = "underrun";
        else if (at - now > max) anchored = "ahead";
      }
      if (anchored !== undefined) {
        if (lastSeq !== undefined) c.reanchors++;
        if (anchored === "underrun") c.underruns++;
        anchorSeq = seq;
        anchorAt = now + target;
        at = anchorAt;
      }
      lastSeq = seq;
      c.played++;
      return anchored === undefined ? { at } : { at, anchored };
    },
    counts(): ScheduleCounts {
      return { ...c };
    },
  };
}
