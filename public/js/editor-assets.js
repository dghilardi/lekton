/*
 * Editor helpers — what the visual editor can keep of a page, file upload and
 * image insertion. Called from Leptos/WASM via wasm_bindgen bindings.
 */
import { create, destroy, getHTML } from "/js/tiptap.js";

/**
 * Whether the visual editor would give a page back whole. TipTap silently drops
 * whatever it has no extension for (tables, task lists, diagrams, …), so the
 * page is run through it and compared instead of checked against a list.
 *
 * @param {string} html - The page as rendered for the editor
 * @returns {boolean}
 */
export function visualEditorKeeps(html) {
    const host = document.createElement("div");
    host.id = "lekton-editor-check";
    host.hidden = true;
    document.body.append(host);
    try {
        create(host.id, html, false, () => {}, () => {});
        return _outline(getHTML(host.id)) === _outline(html);
    } catch (e) {
        console.error("Could not check the page against the visual editor:", e);
        return false;
    } finally {
        destroy(host.id);
        host.remove();
    }
}

/** Elements TipTap writes under another name. */
const _SAME = { B: "STRONG", I: "EM", DEL: "S", STRIKE: "S" };

/**
 * A page as its pieces of text, and its elements without any, each with the
 * elements around it. Spacing, wrappers without attributes and what the server
 * adds by itself are left out, since losing them changes nothing.
 */
function _outline(html) {
    const pieces = [];
    const add = (around, text) => {
        const key = [...around].sort().join("|");
        const last = pieces.at(-1);
        if (text && last?.text && last.key === key) last.text += text;
        else pieces.push({ key, text });
    };
    // Returns whether it added anything.
    const walk = (node, around, inCode) => {
        if (node.nodeType !== Node.ELEMENT_NODE) {
            const text = inCode ? node.data : node.data.replace(/\s+/g, "");
            const isComment = node.nodeType === Node.COMMENT_NODE;
            if (text) add(isComment ? [...around, "comment"] : around, text);
            return !!text;
        }
        const name = _SAME[node.nodeName] ?? node.nodeName;
        const attributes = [...node.attributes]
            .filter((a) => !["rel", "target"].includes(a.name))
            .filter((a) => !(a.name === "id" && /^H\d$/.test(name) && a.value === _headingId(node)))
            .map((a) => `${a.name}=${a.value}`)
            .sort();
        const skipped = !attributes.length && ["P", "DIV", "SPAN"].includes(name);
        const inside = skipped ? around : [...around, [name, ...attributes].join(" ")];
        let filled = false;
        for (const child of node.childNodes) {
            filled = walk(child, inside, inCode || name === "PRE") || filled;
        }
        if (!filled && !skipped) add(inside, "");
        return filled || !skipped;
    };
    for (const node of new DOMParser().parseFromString(html, "text/html").body.childNodes) {
        walk(node, [], false);
    }
    return JSON.stringify(pieces);
}

/** The id the server gives a heading by itself (`slugify` in markdown.rs). */
function _headingId(heading) {
    return heading.textContent
        .replace(/[&<>]/g, (c) => ({ "&": "-amp-", "<": "-lt-", ">": "-gt-" })[c])
        .toLowerCase()
        .split(/[^\p{Alphabetic}\p{N}]+/u)
        .filter(Boolean)
        .join("-");
}

/**
 * Insert an image at the cursor: as Markdown when the page is edited as source,
 * otherwise in the TipTap editor, through the global editor registry.
 */
export function insertImage(editorId, src, name) {
    const field = document.getElementById(editorId);
    if (field instanceof HTMLTextAreaElement) {
        const alt = name.replace(/[\\[\]]/g, "\\$&");
        const target = /[\s()]/.test(src) ? `<${src}>` : src;
        field.setRangeText(`![${alt}](${target})`, field.selectionStart, field.selectionEnd, "end");
        field.dispatchEvent(new Event("input", { bubbles: true }));
        field.focus();
        return;
    }
    const entry = window._leptosTiptapEditors.get(editorId);
    if (!entry || !entry.editor) {
        console.error("Editor not found:", editorId);
        return;
    }
    entry.editor.chain().focus().setImage({ src, alt: name, title: name }).run();
    if (entry.onSelection) {
        const state = _getSelectionState(entry.editor);
        entry.onSelection(state);
    }
}

function _getSelectionState(editor) {
    return {
        h1: editor.isActive("heading", { level: 1 }),
        h2: editor.isActive("heading", { level: 2 }),
        h3: editor.isActive("heading", { level: 3 }),
        h4: editor.isActive("heading", { level: 4 }),
        h5: editor.isActive("heading", { level: 5 }),
        h6: editor.isActive("heading", { level: 6 }),
        paragraph: editor.isActive("paragraph"),
        bold: editor.isActive("bold"),
        italic: editor.isActive("italic"),
        strike: editor.isActive("strike"),
        blockquote: editor.isActive("blockquote"),
        highlight: editor.isActive("highlight"),
        bullet_list: editor.isActive("bulletList"),
        ordered_list: editor.isActive("orderedList"),
        align_left: editor.isActive({ textAlign: "left" }),
        align_center: editor.isActive({ textAlign: "center" }),
        align_right: editor.isActive({ textAlign: "right" }),
        align_justify: editor.isActive({ textAlign: "justify" }),
        link: editor.isActive("link"),
        youtube: editor.isActive("youtube"),
    };
}

/**
 * Opens a file picker for images, uploads the selected file to the asset registry,
 * and inserts the image into the page.
 *
 * @param {string} editorId - The id of the page's editor
 * @returns {Promise<string|null>} The asset URL, or null if cancelled
 */
export async function uploadAndInsertImage(editorId) {
    return new Promise((resolve) => {
        const input = document.createElement("input");
        input.type = "file";
        input.accept = "image/*";

        input.onchange = async () => {
            const file = input.files[0];
            if (!file) {
                resolve(null);
                return;
            }

            try {
                const formData = new FormData();
                formData.append("file", file);

                const resp = await fetch("/api/v1/editor/upload-asset", {
                    method: "POST",
                    body: formData,
                });

                if (!resp.ok) {
                    const err = await resp.text();
                    console.error("Upload failed:", err);
                    resolve(null);
                    return;
                }

                const data = await resp.json();
                insertImage(editorId, data.url, file.name);
                resolve(data.url);
            } catch (e) {
                console.error("Upload error:", e);
                resolve(null);
            }
        };

        input.addEventListener("cancel", () => resolve(null));
        input.click();
    });
}

/**
 * Opens a file picker for any file type, uploads it to the asset registry,
 * and returns the asset info.
 *
 * @returns {Promise<object|null>} Asset info { key, url, content_type, size_bytes } or null
 */
export async function uploadAsset() {
    return new Promise((resolve) => {
        const input = document.createElement("input");
        input.type = "file";

        input.onchange = async () => {
            const file = input.files[0];
            if (!file) {
                resolve(null);
                return;
            }

            try {
                const formData = new FormData();
                formData.append("file", file);

                const resp = await fetch("/api/v1/editor/upload-asset", {
                    method: "POST",
                    body: formData,
                });

                if (!resp.ok) {
                    const err = await resp.text();
                    console.error("Upload failed:", err);
                    resolve(null);
                    return;
                }

                const data = await resp.json();
                resolve(data);
            } catch (e) {
                console.error("Upload error:", e);
                resolve(null);
            }
        };

        input.addEventListener("cancel", () => resolve(null));
        input.click();
    });
}
