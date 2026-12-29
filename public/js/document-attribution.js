function selectedChanges(range) {
    const changes = new Set();
    let partial = false;
    const start = range.commonAncestorContainer;
    const walker = document.createTreeWalker(start, NodeFilter.SHOW_TEXT);

    for (let node = start.nodeType === Node.TEXT_NODE ? start : walker.nextNode();
        node; node = walker.nextNode()) {
        if (!range.intersectsNode(node)) continue;
        const from = range.startContainer === node ? range.startOffset : 0;
        const to = range.endContainer === node ? range.endOffset : node.length;
        if (!node.data.slice(from, to).trim()) continue;

        const marker = node.parentElement?.closest("[data-lekton-source-change]");
        if (marker) changes.add(Number(marker.dataset.lektonSourceChange));
        else partial = true;
    }
    return { indices: [...changes], partial };
}

export function watch_source_selection(root, update) {
    const body = root.querySelector("[data-lekton-markdown]");
    const action = root.querySelector("[data-source-action]");
    if (!body || !action) return () => {};

    let current = null;
    let activeRange = null;
    let actionPressed = false;

    function send(value) {
        const previous = JSON.stringify(current);
        current = value;
        if (JSON.stringify(value) !== previous) update(value);
    }

    function position() {
        if (!activeRange) return;
        const width = document.documentElement.clientWidth;
        const height = window.innerHeight;
        const bounds = root.getBoundingClientRect();
        const text = activeRange.getBoundingClientRect();
        action.style.visibility = text.bottom < 0 || text.top > height ? "hidden" : "";
        const right = Math.max(12, width - bounds.right);
        let bottom = 16;
        if (width < 640 && text.bottom > 0) {
            // Leave room for the selection handles. Near the viewport edge,
            // move the action above the text instead of covering it.
            bottom = text.bottom + 86 <= height
                ? height - text.bottom - 70
                : Math.max(16, Math.min(height - 128, height - text.top + 26));
        }
        root.style.setProperty("--source-right", right + "px");
        root.style.setProperty("--source-bottom", bottom + "px");
        root.style.setProperty("--source-menu-max", Math.max(72, Math.min(288, height - bottom - 50)) + "px");
    }

    function onSelection() {
        if (actionPressed || action.contains(document.activeElement)) return;
        const selection = document.getSelection();
        if (!selection || selection.isCollapsed
            || !body.contains(selection.anchorNode) || !body.contains(selection.focusNode)) {
            activeRange = null;
            send(null);
            return;
        }
        activeRange = selection.getRangeAt(0);
        const result = selectedChanges(activeRange);
        position();
        send(result.indices.length ? result : null);
    }

    function onPointerDown(event) {
        actionPressed = action.contains(event.target);
        if (actionPressed) return;
        action.querySelector("details[open]")?.removeAttribute("open");
        if (action.contains(document.activeElement)) document.activeElement.blur();
    }

    function onMouseDown(event) {
        // Keep the text selected when a mouse activates the action or its menu.
        if (event.target.closest("a, summary")) event.preventDefault();
    }

    function onKeyDown(event) {
        if (event.key !== "Escape" || !current) return;
        if (action.contains(document.activeElement)) {
            document.activeElement.blur();
        }
        document.getSelection()?.removeAllRanges();
        activeRange = null;
        actionPressed = false;
        send(null);
    }

    document.addEventListener("selectionchange", onSelection);
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    action.addEventListener("mousedown", onMouseDown);
    window.addEventListener("resize", position);
    window.addEventListener("scroll", position, { passive: true });

    return () => {
        document.removeEventListener("selectionchange", onSelection);
        document.removeEventListener("pointerdown", onPointerDown);
        document.removeEventListener("keydown", onKeyDown);
        action.removeEventListener("mousedown", onMouseDown);
        window.removeEventListener("resize", position);
        window.removeEventListener("scroll", position);
    };
}
