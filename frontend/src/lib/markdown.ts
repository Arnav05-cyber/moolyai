/**
 * Normalize `\(...\)` / `\[...\]` LaTeX delimiters that some models emit into
 * the `$...$` / `$$...$$` forms understood by remark-math.
 */
export function normalizeMathDelimiters(content: string): string {
  // Leave fenced code blocks untouched so examples aren't rewritten.
  const parts = content.split(/(```[\s\S]*?```)/g);
  return parts
    .map((part, index) => {
      if (index % 2 === 1) return part;
      return part
        .replace(/\\\[([\s\S]+?)\\\]/g, (_match, expr: string) => {
          return `\n$$\n${expr.trim()}\n$$\n`;
        })
        .replace(/\\\(([\s\S]+?)\\\)/g, (_match, expr: string) => {
          return `$${expr.trim()}$`;
        });
    })
    .join("");
}
