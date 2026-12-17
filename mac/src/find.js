(text, wanted) => {
  // Text that runs through links and bold words is found too, but not across paragraphs.
  const blocks = new Map();
  const blockOf = element => {
    if (!element) return null;
    if (!blocks.has(element)) {
      const display = getComputedStyle(element).display;
      blocks.set(element, display.startsWith("inline") ? blockOf(element.parentElement) : element);
    }
    return blocks.get(element);
  };
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, node => {
    const parent = node.parentElement;
    if (!parent || /^(SCRIPT|STYLE|NOSCRIPT|TEXTAREA|TEMPLATE)$/.test(parent.tagName)) {
      return NodeFilter.FILTER_REJECT;
    }
    return parent.getClientRects().length ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT;
  });
  // Some letters change their length in lower case, which would move everything after them.
  const lower = string =>
    Array.from(string, c => (c.toLowerCase().length === c.length ? c.toLowerCase() : c)).join("");
  const nodes = [];
  let all = "";
  let lastBlock = null;
  while (walker.nextNode()) {
    const node = walker.currentNode;
    const block = blockOf(node.parentElement);
    if (block !== lastBlock) all += "\n";
    lastBlock = block;
    nodes.push([all.length, node]);
    all += lower(node.data).replace(/\s/g, " ");
  }
  const searched = lower(text).replace(/\s/g, " ");
  const matches = [];
  for (let at = all.indexOf(searched); at >= 0; at = all.indexOf(searched, at + searched.length)) {
    matches.push(at);
  }
  const selection = getSelection();
  selection.removeAllRanges();
  if (!matches.length) return [0, 0];
  const index = ((wanted % matches.length) + matches.length) % matches.length;
  const locate = (position, isEnd) => {
    let low = 0;
    let high = nodes.length - 1;
    while (low < high) {
      const middle = Math.ceil((low + high) / 2);
      if (nodes[middle][0] < position + (isEnd ? 0 : 1)) low = middle;
      else high = middle - 1;
    }
    const [start, node] = nodes[low];
    return [node, Math.min(Math.max(position - start, 0), node.length)];
  };
  const range = document.createRange();
  range.setStart(...locate(matches[index], false));
  range.setEnd(...locate(matches[index] + searched.length, true));
  selection.addRange(range);
  const box = range.getBoundingClientRect();
  if (box.top < 0 || box.bottom > innerHeight || box.left < 0 || box.right > innerWidth) {
    range.startContainer.parentElement.scrollIntoView({ block: "center" });
  }
  return [index, matches.length];
}
