import { escapeHtml } from "./ui-utils.js";

/**
 * Fast, XSS-safe Obsidian-flavored Markdown renderer.
 * Supports: headings, bold/italic/strike, fenced & inline code, tables,
 * blockquotes, ordered/unordered lists, interactive checkboxes,
 * [[wiki-links]], #tags, links, horizontal rules.
 */
export function renderMarkdown(source) {
  if (!source) return "";

  const lines = source.replace(/\r\n/g, "\n").split("\n");
  const out = [];
  let i = 0;
  let checkboxIndex = 0;

  while (i < lines.length) {
    const line = lines[i];

    // Fenced code block
    if (/^\s*```/.test(line)) {
      const lang = line.trim().slice(3).trim();
      const codeLines = [];
      i++;
      while (i < lines.length && !/^\s*```/.test(lines[i])) {
        codeLines.push(lines[i]);
        i++;
      }
      i++; // closing fence
      out.push(
        `<pre><code class="lang-${escapeHtml(lang)}">${escapeHtml(codeLines.join("\n"))}</code></pre>`
      );
      continue;
    }

    // Blank line
    if (/^\s*$/.test(line)) {
      i++;
      continue;
    }

    // Horizontal rule
    if (/^\s*([-*_])\1{2,}\s*$/.test(line)) {
      out.push("<hr />");
      i++;
      continue;
    }

    // Heading
    const headingMatch = line.match(/^(#{1,6})\s+(.+)$/);
    if (headingMatch) {
      const level = headingMatch[1].length;
      out.push(`<h${level}>${renderInline(headingMatch[2].trim())}</h${level}>`);
      i++;
      continue;
    }

    // Blockquote
    if (/^\s*>\s?/.test(line)) {
      const qLines = [];
      while (i < lines.length && /^\s*>\s?/.test(lines[i])) {
        qLines.push(lines[i].replace(/^\s*>\s?/, ""));
        i++;
      }
      out.push(`<blockquote>${qLines.map((l) => renderInline(l)).join("<br />")}</blockquote>`);
      continue;
    }

    // Table (header + separator)
    if (
      line.includes("|") &&
      i + 1 < lines.length &&
      /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?\s*$/.test(lines[i + 1])
    ) {
      const headers = parseTableRow(line);
      i += 2;
      const rows = [];
      while (i < lines.length && lines[i].includes("|") && !/^\s*$/.test(lines[i])) {
        rows.push(parseTableRow(lines[i]));
        i++;
      }
      const thead = `<thead><tr>${headers.map((c) => `<th>${renderInline(c)}</th>`).join("")}</tr></thead>`;
      const tbody = `<tbody>${rows
        .map((r) => `<tr>${r.map((c) => `<td>${renderInline(c)}</td>`).join("")}</tr>`)
        .join("")}</tbody>`;
      out.push(`<table>${thead}${tbody}</table>`);
      continue;
    }

    // Task checklist item
    if (/^\s*[-*+]\s+\[([ xX])\]\s+/.test(line)) {
      const items = [];
      while (i < lines.length && /^\s*[-*+]\s+\[([ xX])\]\s+/.test(lines[i])) {
        const m = lines[i].match(/^\s*[-*+]\s+\[([ xX])\]\s+(.*)$/);
        const checked = m[1].toLowerCase() === "x";
        const idx = checkboxIndex++;
        items.push(
          `<li class="task-list-item ${checked ? "checked" : ""}">
            <input type="checkbox" data-checkbox-line="${i}" data-checkbox-idx="${idx}" ${checked ? "checked" : ""} />
            <span>${renderInline(m[2])}</span>
          </li>`
        );
        i++;
      }
      out.push(`<ul class="task-list">${items.join("")}</ul>`);
      continue;
    }

    // Unordered list
    if (/^\s*[-*+]\s+/.test(line)) {
      const items = [];
      while (
        i < lines.length &&
        /^\s*[-*+]\s+/.test(lines[i]) &&
        !/^\s*[-*+]\s+\[([ xX])\]\s+/.test(lines[i])
      ) {
        const text = lines[i].replace(/^\s*[-*+]\s+/, "");
        items.push(`<li>${renderInline(text)}</li>`);
        i++;
      }
      out.push(`<ul>${items.join("")}</ul>`);
      continue;
    }

    // Ordered list
    if (/^\s*\d+\.\s+/.test(line)) {
      const items = [];
      while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i])) {
        const text = lines[i].replace(/^\s*\d+\.\s+/, "");
        items.push(`<li>${renderInline(text)}</li>`);
        i++;
      }
      out.push(`<ol>${items.join("")}</ol>`);
      continue;
    }

    // Paragraph
    const paraLines = [];
    while (
      i < lines.length &&
      !/^\s*$/.test(lines[i]) &&
      !/^\s*```/.test(lines[i]) &&
      !/^#{1,6}\s+/.test(lines[i]) &&
      !/^\s*>\s?/.test(lines[i]) &&
      !/^\s*[-*+]\s+/.test(lines[i]) &&
      !/^\s*\d+\.\s+/.test(lines[i]) &&
      !/^\s*([-*_])\1{2,}\s*$/.test(lines[i])
    ) {
      paraLines.push(lines[i]);
      i++;
    }
    out.push(`<p>${paraLines.map((l) => renderInline(l)).join("<br />")}</p>`);
  }

  return out.join("\n");
}

function parseTableRow(line) {
  return line
    .trim()
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|")
    .map((c) => c.trim());
}

function sanitizeExternalUrl(rawUrl) {
  try {
    const parsed = new URL(rawUrl);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.href;
    }
  } catch {
    return null;
  }
  return null;
}

function renderInline(text) {
  const raw = String(text ?? "").replace(/\u0000/g, "");
  const slots = [];
  const hold = (html) => {
    const idx = slots.length;
    slots.push(html);
    return `\u0000S${idx}\u0000`;
  };
  const restore = (str) => str.replace(/\u0000S(\d+)\u0000/g, (_, idx) => slots[Number(idx)] || "");

  // 1. Protect inline code spans first
  let work = raw.replace(/`([^`]+)`/g, (_, code) => hold(`<code>${escapeHtml(code)}</code>`));

  // 2. Wiki-links: [[Target]] or [[Target|Alias]]
  work = work.replace(/\[\[([^\]|]+)(?:\|([^\]]+))?\]\]/g, (_, target, alias) => {
    const cleanTarget = target.trim();
    const label = (alias || cleanTarget).trim();
    return hold(
      `<a class="wiki-link" data-wikilink="${escapeHtml(cleanTarget)}" href="#">${escapeHtml(label)}</a>`
    );
  });

  // 3. External markdown links: [label](url)
  work = work.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, (match, label, url) => {
    const safeUrl = sanitizeExternalUrl(url);
    if (!safeUrl) return match;
    const safeLabel = restore(escapeHtml(label));
    return hold(
      `<a class="ext-link" href="${escapeHtml(safeUrl)}" target="_blank" rel="noopener noreferrer">${safeLabel}</a>`
    );
  });

  // 4. Escape remaining plain text once
  let safe = escapeHtml(work);

  // 5. Formatting on plain text only (protected links/code cannot be mutated)
  safe = safe.replace(/\*\*\*([^*]+)\*\*\*/g, "<strong><em>$1</em></strong>");
  safe = safe.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
  safe = safe.replace(/__([^_]+)__/g, "<strong>$1</strong>");
  safe = safe.replace(/(^|[^*])\*([^*\n]+)\*/g, "$1<em>$2</em>");
  safe = safe.replace(/~~([^~]+)~~/g, "<del>$1</del>");

  // 6. Inline #tags (Unicode letters, numbers, _, -, /)
  safe = safe.replace(/(^|[\s(])#([\p{L}\p{N}_\-/]+)/gu, (match, prefix, tag) => {
    if (/^\d+$/.test(tag)) return match;
    return `${prefix}<span class="inline-tag" data-tag="${tag}">#${tag}</span>`;
  });

  // 7. Restore protected HTML slots
  return restore(safe);
}
