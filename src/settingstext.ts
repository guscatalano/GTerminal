/// How a settings row says what it does: its first sentence on show, the
/// rest behind More. The descriptions were written as paragraphs - median
/// 150 characters, the longest over 400 - and every row showing all of it
/// was the "too much text" the page was redesigned for. Nothing is cut:
/// More shows the whole of it, and search still reads the whole of it.
export function splitDesc(desc: string): { lead: string; rest: string } {
  // A sentence ends at . ! or ? followed by a space and a capital, a
  // bracket or a quote, so "src/main.ts:4821" and "e.g. foo" stay whole.
  const ends = /[.!?](?=\s+[A-Z(`"\u2018\u201C])/g;
  let m: RegExpExecArray | null;
  while ((m = ends.exec(desc))) {
    const lead = desc.slice(0, m.index + 1);
    // Too short to say anything alone ("Off by default."): take the next one too.
    if (lead.length < 24) continue;
    const rest = desc.slice(m.index + 1).trim();
    return { lead, rest };
  }
  return { lead: desc, rest: "" };
}

/// A select whose only choices are on and off, which the page draws as a
/// switch.
export function isOnOff(values: string[]): boolean {
  return values.length === 2 && values.includes("on") && values.includes("off");
}
