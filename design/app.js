"use strict";

// Pages with forms render <meta name="csrf-token">; HTMX requests send it as a header.
document.addEventListener("htmx:configRequest", (event) => {
  const token = document.querySelector('meta[name="csrf-token"]');
  if (token) {
    event.detail.headers["X-CSRF-Token"] = token.content;
  }
});

function selectVariant(card, followLink = false) {
  const options = card.querySelector("[data-variant-options]");
  if (options.disabled) return;
  const panels = [...card.querySelectorAll("[data-variant]")];
  const target = followLink && panels.find((p) => p.id && "#" + p.id === location.hash);
  if (target) document.getElementById("variant-" + target.dataset.variant).checked = true;
  options.hidden = false;
  const choice = options.querySelector(":checked");
  for (const panel of panels) panel.hidden = panel.dataset.variant !== choice.value;
  if (target) card.scrollIntoView({ block: "nearest" });
}

function showVariants(followLink = false) {
  for (const card of document.querySelectorAll("[data-variants]")) selectVariant(card, followLink);
}
document.addEventListener("change", (event) => {
  if (event.target.matches("[data-variant-options] input")) selectVariant(event.target.closest("[data-variants]"));
});
document.addEventListener("htmx:afterSwap", () => {
  if (document.querySelector("[data-variant-options][hidden]")) showVariants();
});
window.addEventListener("hashchange", () => showVariants(true));
window.addEventListener("pageshow", () => showVariants());
showVariants(true);

// Confirmation dialogs (templates/components/dialog.html).
document.addEventListener("click", (event) => {
  const opener = event.target.closest("[data-dialog-open]");
  if (opener) {
    document.getElementById(opener.dataset.dialogOpen)?.showModal();
    return;
  }
  const closer = event.target.closest("[data-dialog-close]");
  if (closer) {
    closer.closest("dialog")?.close();
  }
});

// A failed request leaves the dialog open, so the action does not look done.
document.addEventListener("htmx:afterRequest", (event) => {
  if (event.detail.successful) {
    event.target.closest("dialog:not(.quick-search)")?.close();
  }
});

// Escape puts a recipe cell back to its saved value, so leaving it saves nothing
// (templates/components/recipe.html, method.html).
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && event.target.matches(".recipe-input, .method-table .field-input")) {
    event.target.value = event.target.defaultValue;
  }
});

const typing = (event) => event.target.closest('input, textarea, select, [contenteditable]:not([contenteditable="false"])');
const plainKey = (event) => !typing(event) && !document.querySelector("dialog[open]") && !event.ctrlKey && !event.metaKey && !event.altKey && !event.defaultPrevented;

// "/" jumps to the search field above a list (templates/components/search.html); "n"
// opens Nieuw (list_toolbar in templates/components/staff.html).
document.addEventListener("keydown", (event) => {
  const field = document.querySelector("[data-search]");
  const add = document.querySelector("[data-new]");
  if (event.key === "/" && field && plainKey(event)) {
    event.preventDefault();
    field.focus();
    field.select();
  } else if (event.key === "n" && add && plainKey(event)) {
    event.preventDefault();
    add.click();
  }
});

// ⌘K or Ctrl-K, or the rail's search link, opens the search over every list
// (templates/staff/quick_search_dialog.html). Arrow keys walk the results; Enter in the
// field opens the first one.
const openSearch = () => {
  const dialog = document.getElementById("zoek-overal");
  if (dialog && !dialog.open) {
    dialog.showModal();
    dialog.querySelector("input")?.select();
  }
  return Boolean(dialog);
};
document.addEventListener("keydown", (event) => {
  if (event.key.toLowerCase() === "k" && (event.metaKey || event.ctrlKey) && !event.altKey && openSearch()) {
    event.preventDefault();
  }
});
document.addEventListener("click", (event) => {
  if (event.target.closest("[data-search-open]") && !event.metaKey && !event.ctrlKey && openSearch()) {
    event.preventDefault();
  }
});
document.addEventListener("keydown", (event) => {
  const dialog = event.target.closest?.("#zoek-overal");
  if (!dialog) {
    return;
  }
  const items = [dialog.querySelector("input"), ...dialog.querySelectorAll(".quick-search-hit")];
  const at = items.indexOf(document.activeElement);
  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
    event.preventDefault();
    items[(at + (event.key === "ArrowDown" ? 1 : items.length - 1)) % items.length]?.focus();
  } else if (event.key === "Enter" && at === 0 && items[1]) {
    event.preventDefault();
    items[1].click();
  }
});

// Fields that save on their own (ADR 0056, autosave in templates/components/staff.html).
// A 422 brings the field back with its error, so it is swapped in. An answer is not
// swapped over a field that changed since it was sent: that newer value is on its way.
// A request that fails keeps the field as typed and shows a toast with "Opnieuw".
// The header and Berekend come out of band with every save: an older answer never
// replaces what a newer one showed. A link clicked while a save is under way waits for it.
const sent = new WeakMap();
// The dough weight follows the recipe scale, not the person typing (see below).
const values = (form) => {
  const data = new FormData(form);
  data.delete("gewicht");
  return new URLSearchParams(data).toString();
};
const shown = new Map();
let sentCount = 0;
let swapping = 0;
let pending = 0;
let leaveTo = "";
let leaveForm = null;
document.addEventListener("htmx:beforeRequest", (event) => {
  const form = event.detail.elt;
  if (form.matches?.("[data-autosave]")) {
    sent.set(form, values(form));
    document.getElementById(`toast-${form.id}`)?.remove();
    event.detail.xhr.autosave = ++sentCount;
    pending += 1;
    const xhr = event.detail.xhr;
    xhr.addEventListener("loadend", () => {
      pending -= 1;
      if (xhr.status < 200 || xhr.status > 299) {
        leaveTo = "";
        leaveForm = null;
      }
      if (pending === 0 && leaveForm) {
        const waiting = leaveForm;
        leaveForm = null;
        if (!dirty()) {
          waiting.requestSubmit();
        }
      }
      if (pending === 0 && leaveTo) {
        if (dirty()) {
          leaveTo = "";
        } else {
          location.assign(leaveTo);
        }
      }
    });
  }
});
document.addEventListener("htmx:oobBeforeSwap", (event) => {
  const id = event.detail.target?.id;
  if (swapping && id && id !== "toasts") {
    if ((shown.get(id) ?? 0) > swapping) {
      event.detail.shouldSwap = false;
    } else {
      shown.set(id, swapping);
    }
  }
});
document.addEventListener("click", (event) => {
  const link = event.target.closest("a[href]:not([hx-get])");
  if (pending > 0 && link && !link.target && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.defaultPrevented) {
    event.preventDefault();
    leaveTo = link.href;
  }
});
const unsaved = (input) => (input.type === "checkbox" ? input.checked !== input.defaultChecked : input.value !== input.defaultValue);
const dirty = () => [...document.querySelectorAll("[data-autosave] input:not([type=hidden]), [data-autosave] textarea")].some(unsaved)
  || [...document.querySelectorAll("[data-autosave] select")].some((select) => select.selectedIndex !== Math.max([...select.options].findIndex((option) => option.defaultSelected), 0))
  || Boolean(document.querySelector("[data-autosave] .field-invalid"));
let submitting = false;
document.addEventListener("submit", (event) => {
  const plain = !event.target.matches("[data-autosave], [hx-get], [hx-post]");
  if (plain && pending > 0) {
    event.preventDefault();
    leaveForm = event.target;
    return;
  }
  submitting = plain && !dirty();
});
// A form with data-submit-once ignores a second tap for a few seconds while the next page
// loads. After that, or back on the page (back button), it posts again, so a stopped load
// can be retried.
const SUBMIT_ONCE_MS = 5000;
document.addEventListener("submit", (event) => {
  const form = event.target;
  if (event.defaultPrevented || !form.matches("[data-submit-once]")) {
    return;
  }
  if (Date.now() - Number(form.dataset.sent ?? 0) < SUBMIT_ONCE_MS) {
    event.preventDefault();
    return;
  }
  form.dataset.sent = String(Date.now());
});
window.addEventListener("pageshow", () => {
  document.querySelectorAll("[data-submit-once][data-sent]").forEach((form) => delete form.dataset.sent);
});
["input", "focusin"].forEach((type) => document.addEventListener(type, (event) => {
  if (event.target.closest?.("[data-autosave]")) {
    leaveTo = "";
    leaveForm = null;
  }
}));
window.addEventListener("beforeunload", (event) => {
  if ((pending > 0 || dirty()) && !leaveTo && !submitting) {
    event.preventDefault();
  }
});
document.addEventListener("htmx:beforeSwap", (event) => {
  const form = event.detail.elt;
  swapping = event.detail.xhr.autosave ?? 0;
  if (!form.matches?.("[data-autosave]")) {
    return;
  }
  if (event.detail.xhr.status === 422) {
    event.detail.shouldSwap = true;
    event.detail.isError = false;
  }
  if (form.isConnected && sent.get(form) !== values(form)) {
    event.detail.shouldSwap = false;
  }
});
const failed = (event) => {
  const form = event.detail.elt;
  const template = document.getElementById("toast-mislukt");
  if (!form.matches?.("[data-autosave]") || !template || event.detail.xhr?.status === 422) {
    return;
  }
  const toast = template.content.firstElementChild.cloneNode(true);
  toast.id = `toast-${form.id}`;
  toast.querySelector("[data-toast-field]").textContent = form.dataset.autosave;
  toast.querySelector("[data-toast-retry]").setAttribute("form", form.id);
  document.getElementById(toast.id)?.remove();
  document.getElementById("toasts")?.append(toast);
};
document.addEventListener("htmx:responseError", failed);
document.addEventListener("htmx:sendError", failed);
document.addEventListener("click", (event) => {
  event.target.closest("[data-toast-close]")?.closest(".toast")?.remove();
});

// A stepper's round buttons change the number between them
// (templates/components/field.html).
document.addEventListener("click", (event) => {
  const button = event.target.closest("[data-step]");
  const input = button?.closest(".stepper")?.querySelector("input");
  if (!input || input.disabled || input.readOnly) {
    return;
  }
  const before = input.value;
  if (button.dataset.step === "down") {
    input.stepDown();
  } else {
    input.stepUp();
  }
  if (input.value === before) {
    return;
  }
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.dispatchEvent(new Event("change", { bubbles: true }));
});

// The staff rail toggle narrows the menu to icons. The server reads the cookie, so the
// next page renders the same way without a flash (templates/staff/layout.html).
document.addEventListener("click", (event) => {
  const toggle = event.target.closest("[data-nav-toggle]");
  if (!toggle) {
    return;
  }
  const compact = document.getElementById(toggle.getAttribute("aria-controls"))?.classList.toggle("staff-rail-compact");
  toggle.setAttribute("aria-pressed", String(Boolean(compact)));
  document.cookie = `staff_nav=${compact ? "compact" : "wide"}; path=/staff; max-age=31536000; samesite=lax${location.protocol === "https:" ? "; secure" : ""}`;
});

// A button with data-copy copies the text of that field, and says so on itself
// (templates/components/button.html).
document.addEventListener("click", (event) => {
  const button = event.target.closest("[data-copy]");
  const field = button && document.getElementById(button.dataset.copy);
  if (!field || !navigator.clipboard) {
    return;
  }
  navigator.clipboard.writeText(field.value).then(() => {
    const label = button.querySelector(".button-label");
    if (label) {
      label.textContent = button.dataset.copied;
    }
  });
});

const importOptions = new WeakMap();
const importLetters = { æ: "ae", đ: "d", ħ: "h", ı: "i", ł: "l", ø: "o", œ: "oe", ß: "ss", ŧ: "t" };
function filterImportChoices(input) {
  const choice = document.getElementById(input.getAttribute("aria-controls"));
  const status = input.parentElement.querySelector("output");
  const words = input.value.toLowerCase().normalize("NFKD").replace(/\p{M}/gu, "")
    .replace(/[æđħıłøœßŧ]/gu, (letter) => importLetters[letter]).match(/[\p{L}\p{N}]+/gu) ?? [];
  const selected = choice.value;
  if (!importOptions.has(choice)) importOptions.set(choice, [...choice.options]);
  let matches = 0;
  const visible = importOptions.get(choice).filter((option) => {
    const terms = option.dataset.importTerms;
    if (terms === undefined) return true;
    const match = words.every((word) => terms.includes(word));
    if (match) matches++;
    return match || option.value === selected;
  });
  choice.replaceChildren(...visible);
  choice.value = selected;
  status.textContent = !words.length ? "" : matches ? `${status.dataset.matches} (${matches})` : status.dataset.none;
}
function enableImportSearch() {
  for (const box of document.querySelectorAll("[data-import-filter][hidden]")) box.hidden = false;
}
window.addEventListener("pageshow", enableImportSearch);
document.addEventListener("htmx:load", enableImportSearch);
document.addEventListener("input", (event) => {
  if (event.target.matches("[data-import-search]")) filterImportChoices(event.target);
});
document.addEventListener("keydown", (event) => {
  if (event.key === "Enter" && !event.isComposing && event.target.matches("[data-import-search]")) {
    event.preventDefault();
    document.getElementById(event.target.getAttribute("aria-controls")).focus();
  }
});

// The recipe import review (templates/staff/recipe_import_task.html): name, role and
// hydration count only for a new ingredient; a chosen ingredient shows its own role.
const importLine = (line) => {
  const choice = line.querySelector("[data-import-choice]");
  const role = line.querySelector("[data-import-role]");
  const fresh = choice.value === "new";
  line.querySelector("[data-import-role-text]").textContent = fresh ? "" : choice.selectedOptions[0]?.dataset.role ?? "";
  const hydration = line.querySelector("[data-import-hydration]");
  const name = line.querySelector("[data-import-name]");
  for (const [field, shown] of [[name, fresh], [role, fresh], [hydration, fresh && role.value === "starter"]]) {
    field.hidden = !shown;
    line.querySelector(`label[for="${field.id}"]`).hidden = !shown;
  }
};
document.addEventListener("change", (event) => {
  const line = event.target.closest?.("[data-import-line]");
  if (line) {
    if (event.target.matches("[data-import-choice]")) {
      const search = line.querySelector("[data-import-search]");
      if (search?.value) filterImportChoices(search);
    }
    importLine(line);
  }
});
// A reload can bring back the chosen values without a change event.
window.addEventListener("pageshow", () => document.querySelectorAll("[data-import-line]").forEach(importLine));

// A preferment on the import review is one starter ingredient or its own recipe: only the
// fields of the choice made show and are sent.
const importStarter = (box) => {
  const as = `${box.dataset.importStarter}:${document.getElementById(box.dataset.importStarter).value}`;
  document.querySelectorAll(`[data-import-as^="${box.dataset.importStarter}:"]`).forEach((part) => {
    part.hidden = part.dataset.importAs !== as;
    if (part.matches("fieldset")) {
      part.disabled = part.hidden;
    }
  });
  box.querySelector("[data-import-starter-new]").hidden = document.getElementById(box.dataset.importStarterChoice).value !== "new";
};
document.addEventListener("change", (event) => {
  const box = event.target.closest?.("[data-import-starter]");
  if (box) {
    importStarter(box);
  }
});
window.addEventListener("pageshow", () => document.querySelectorAll("[data-import-starter]").forEach(importStarter));

// A live scale change swaps only the recipe lines (templates/components/recipe.html). The
// other forms on the page post the dough weight too, so they keep showing it after a save.
document.addEventListener("htmx:afterSettle", () => {
  const grams = document.getElementById("receptuur-regels")?.dataset.grams;
  if (grams) {
    document.querySelectorAll("input[type=hidden][name=gewicht]").forEach((input) => {
      input.value = grams;
    });
  }
});

// The answer to a scale change brings the other scale field along. It never replaces a field
// that has focus or was edited after the request went out: that newer value is on its way.
const scaleParts = "#schaal-gewicht, #schaal-stuks";
const scaleEdited = new Map();
let scaleEdits = 0;
let scaleSwapSent = 0;
["input", "change"].forEach((type) => document.addEventListener(type, (event) => {
  const part = event.target.closest?.(scaleParts);
  if (part) {
    scaleEdited.set(part.id, ++scaleEdits);
  }
}));
document.addEventListener("htmx:beforeRequest", (event) => {
  if (event.detail.elt.matches?.(".recipe-scale-field")) {
    event.detail.xhr.scaleSent = scaleEdits;
  }
});
document.addEventListener("htmx:beforeSwap", (event) => {
  scaleSwapSent = event.detail.xhr.scaleSent ?? 0;
});
document.addEventListener("htmx:oobBeforeSwap", (event) => {
  const target = event.detail.target;
  if (target?.matches?.(scaleParts) && (target.contains(document.activeElement) || (scaleEdited.get(target.id) ?? 0) > scaleSwapSent)) {
    event.detail.shouldSwap = false;
  }
});

for (const slot of document.querySelectorAll("[data-photo-crop]")) {
  const find = (selector) => slot.querySelector(selector);
  const file = find("input[type=file]");
  const panel = find("[data-crop-panel]");
  const canvas = find("[data-crop-preview]");
  const shape = find("[data-shape]");
  const zoom = find("[data-zoom]");
  const x = find("[data-pan-x]");
  const y = find("[data-pan-y]");
  const edit = find("[data-recrop]");
  const saved = edit?.elements.namedItem("crop").value;
  const open = find("[data-crop-open]");
  const current = find("[data-current-photo]");
  const upload = find("[data-upload-save]");
  const error = find("[data-crop-error]");
  let image, field, drag;

  const draw = ([left, top, width, height]) => {
    field.value = [left, top, width, height].join(",");
    x.disabled = width === 10000;
    y.disabled = height === 10000;
    const info = find("output");
    const labels = info.dataset;
    info.value = [shape.selectedOptions[0].text, labels.scale + " " + zoom.value + "%", labels.x + " " + x.value + "%", labels.y + " " + y.value + "%"].join(" · ");
    const dx = image.naturalWidth / 10000, dy = image.naturalHeight / 10000;
    const w = width * dx, h = height * dy;
    const scale = Math.min(1, 960 / Math.max(w, h));
    canvas.width = Math.max(1, Math.round(w * scale));
    canvas.height = Math.max(1, Math.round(h * scale));
    canvas.getContext("2d").drawImage(image, left * dx, top * dy, w, h, 0, 0, canvas.width, canvas.height);
  };
  const update = () => {
    const aspect = image.naturalWidth / image.naturalHeight;
    const ratio = Number(shape.value) || aspect;
    const size = 1000000 / zoom.value;
    const width = Math.max(1, Math.round(size * Math.min(1, ratio / aspect)));
    const height = Math.max(1, Math.round(size * Math.min(1, aspect / ratio)));
    draw([Math.round((10000 - width) * x.value / 100), Math.round((10000 - height) * y.value / 100), width, height]);
  };
  const show = ([left, top, width, height]) => {
    const ratio = (width * image.naturalWidth) / (height * image.naturalHeight);
    const closest = [...shape.options].reduce((a, b) => Math.abs(b.value - ratio) < Math.abs(a.value - ratio) ? b : a);
    shape.value = width === height ? "0" : closest.value;
    zoom.value = Math.round(1000000 / Math.max(width, height));
    x.value = width === 10000 ? 50 : 100 * left / (10000 - width);
    y.value = height === 10000 ? 50 : 100 * top / (10000 - height);
    draw([left, top, width, height]);
  };
  const close = () => {
    image = field = drag = null;
    panel.hidden = upload.hidden = error.hidden = true;
    if (edit) {
      edit.hidden = true;
      current.hidden = false;
    }
  };
  const preview = async (replacement) => {
    close();
    if (replacement && !file.files.length) return;
    const photo = new Image();
    image = photo;
    try {
      if (replacement && file.files[0].size > 12 * 1024 * 1024) throw new RangeError();
      photo.src = replacement ? URL.createObjectURL(file.files[0]) : open.dataset.source;
      await photo.decode();
      if (image !== photo) return;
      if (Math.max(photo.naturalWidth, photo.naturalHeight) > 8192 || photo.naturalWidth * photo.naturalHeight > 25000000) throw new RangeError();
      field = (replacement ? file.form : edit).elements.namedItem("crop");
      show(replacement ? [0, 0, 10000, 10000] : saved.split(",").map(Number));
      panel.hidden = false;
      upload.hidden = !replacement;
      if (edit) {
        current.hidden = true;
        edit.hidden = replacement;
      }
      if (!replacement) shape.focus();
    } catch {
      if (image === photo) {
        close();
        if (replacement) file.value = "";
        error.hidden = false;
      }
    } finally {
      if (replacement && photo.src) URL.revokeObjectURL(photo.src);
    }
  };
  file.addEventListener("change", () => preview(true));
  open?.addEventListener("click", () => {
    file.value = "";
    preview(false);
  });
  panel.addEventListener("input", update);
  find("[data-crop-reset]").addEventListener("click", () => show([0, 0, 10000, 10000]));
  find("[data-crop-cancel]").addEventListener("click", () => {
    const focus = upload.hidden ? open : file;
    file.value = "";
    close();
    focus.focus();
  });
  canvas.addEventListener("pointerdown", (event) => {
    if (!event.isPrimary || event.button !== 0) return;
    canvas.setPointerCapture(event.pointerId);
    drag = { x: event.clientX, y: event.clientY, left: +x.value, top: +y.value };
  });
  canvas.addEventListener("pointermove", (event) => {
    if (!drag || !canvas.hasPointerCapture(event.pointerId)) return;
    const [, , width, height] = field.value.split(",").map(Number);
    const rect = canvas.getBoundingClientRect();
    if (!x.disabled) x.value = drag.left - (event.clientX - drag.x) * 100 * width / (rect.width * (10000 - width));
    if (!y.disabled) y.value = drag.top - (event.clientY - drag.y) * 100 * height / (rect.height * (10000 - height));
    update();
  });
  canvas.addEventListener("lostpointercapture", () => { drag = null; });
}

// Screenshots pasted on the recipe import page (templates/staff/recipe_import.html) join
// the photos in the file input, in the order they came, so the upload stays the same
// multipart form. A pasted photo is sent byte for byte as the clipboard gave it (ADR 0061).
// The file picker replaces the input's files, so the photos chosen so far are kept here.
const clipPhotos = [];
let clipPasted = 0;
let clipQueue = Promise.resolve();
// While the upload is under way the photos stay as they were sent.
const clipArea = () => {
  const area = document.querySelector("[data-import-clip]");
  return area && !area.hidden && !area.closest(".htmx-request") ? area : null;
};
const clipShow = (area, message = "") => {
  const files = new DataTransfer();
  clipPhotos.forEach((photo) => files.items.add(photo));
  document.getElementById("photos").files = files.files;
  area.querySelectorAll("[data-import-clip-page]").forEach((page, at) => {
    const photo = clipPhotos[at];
    const thumb = page.querySelector("[data-import-clip-thumb]");
    if (thumb.getAttribute("src")) {
      URL.revokeObjectURL(thumb.getAttribute("src"));
      thumb.removeAttribute("src");
    }
    if (photo) {
      thumb.src = URL.createObjectURL(photo);
    }
    page.querySelector("[data-import-clip-name]").textContent = photo?.name ?? "";
    page.hidden = !photo;
  });
  area.querySelector("[data-import-clip-clear]").hidden = clipPhotos.length < 2;
  area.querySelector("[data-import-clip-status]").textContent = message;
};
// The same check as the server's: the first bytes, not the type the browser names.
const clipKind = async (file) => {
  const head = new Uint8Array(await file.slice(0, 12).arrayBuffer());
  const at = (bytes, from = 0) => bytes.every((byte, i) => head[from + i] === byte);
  if (at([0xff, 0xd8, 0xff])) {
    return ["image/jpeg", "jpg"];
  }
  if (at([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) {
    return ["image/png", "png"];
  }
  if (at([0x52, 0x49, 0x46, 0x46]) && at([0x57, 0x45, 0x42, 0x50], 8)) {
    return ["image/webp", "webp"];
  }
  return null;
};
// `how` is "paste", "drop" or "pick"; the picker already offers only the types the
// server takes. Each step looks the box up again: an error answer replaces the form.
const clipAdd = async (files, how) => {
  const area = clipArea();
  if (!area) {
    return;
  }
  const pages = area.querySelectorAll("[data-import-clip-page]");
  let added = "";
  let refused = "";
  for (const file of files) {
    if (clipPhotos.length >= Number(area.dataset.max)) {
      refused = area.dataset.full;
      break;
    }
    if (file.size > Number(area.dataset.maxBytes)) {
      refused = area.dataset.tooLarge;
      continue;
    }
    let photo = file;
    if (how !== "pick") {
      const kind = await clipKind(file);
      if (!kind) {
        refused = file.type.startsWith("image/") ? area.dataset.wrongType : area.dataset.notPhoto;
        continue;
      }
      if (how === "paste") {
        clipPasted += 1;
        photo = new File([file], `pasted-${clipPasted}.${kind[1]}`, { type: kind[0], lastModified: file.lastModified });
      }
    }
    clipPhotos.push(photo);
    added = pages[clipPhotos.length - 1].dataset.added;
  }
  clipShow(area, [added, refused].filter(Boolean).join(" "));
};
// The upload waits until every queued photo is in the input.
let clipBusy = 0;
const clipSubmit = (disabled) => {
  const submit = document.querySelector("#import-form button[type=submit]");
  if (submit) {
    submit.disabled = disabled;
  }
};
const clipLater = (work) => {
  clipBusy += 1;
  clipSubmit(true);
  const done = () => {
    clipBusy -= 1;
    if (clipBusy === 0 && !document.querySelector("#import-form.htmx-request")) {
      clipSubmit(false);
    }
  };
  clipQueue = clipQueue.then(work, work).then(done, done);
};
// Safari before 14.1 has DataTransfer but cannot construct one.
const clipCanAdd = () => {
  try {
    return Boolean(new DataTransfer());
  } catch {
    return false;
  }
};
// A form sent back with an error keeps the photos chosen so far; a reload keeps what the
// browser put back in the input.
const clipStart = () => {
  const area = document.querySelector("[data-import-clip]");
  if (area?.hidden && clipCanAdd()) {
    if (clipPhotos.length === 0) {
      clipPhotos.push(...[...document.getElementById("photos").files].slice(0, Number(area.dataset.max)));
    }
    area.hidden = false;
    clipSubmit(clipBusy > 0);
    clipShow(area);
  }
};
clipStart();
document.addEventListener("htmx:load", clipStart);
// Clipboard files arrive in `files`, or only as `items` in some browsers.
const clipFiles = (data) => {
  if (!data) {
    return [];
  }
  if (data.files?.length) {
    return [...data.files];
  }
  return [...(data.items ?? [])].filter((item) => item.kind === "file").map((item) => item.getAsFile()).filter(Boolean);
};
// A paste with focus on the select or the file input still adds the photo.
const clipTextField = (target) => target.closest?.('textarea, [contenteditable]:not([contenteditable="false"]), input:not([type=file], [type=checkbox], [type=radio], [type=button], [type=submit])');
const clipTake = (event, data, how) => {
  const area = clipArea();
  const box = event.target.closest?.("[data-import-clip-box]");
  const files = clipFiles(data);
  if (!area || (!box && (clipTextField(event.target) || files.length === 0))) {
    return;
  }
  event.preventDefault();
  if (files.length === 0) {
    area.querySelector("[data-import-clip-status]").textContent = area.dataset.notPhoto;
    return;
  }
  clipLater(() => clipAdd(files, how));
};
document.addEventListener("paste", (event) => clipTake(event, event.clipboardData, "paste"));
document.addEventListener("drop", (event) => {
  if (event.target.closest?.("[data-import-clip-box]")) {
    clipTake(event, event.dataTransfer, "drop");
  }
});
document.addEventListener("dragover", (event) => {
  if (event.target.closest?.("[data-import-clip-box]") && clipArea()) {
    event.preventDefault();
  }
});
// Nothing typed or dropped in stays in the box.
document.addEventListener("input", (event) => {
  const box = event.target.closest?.("[data-import-clip-box]");
  if (box) {
    box.replaceChildren();
  }
});
document.addEventListener("change", (event) => {
  if (clipArea() && event.target.id === "photos") {
    const picked = [...event.target.files];
    clipLater(() => clipAdd(picked, "pick"));
  }
});
// A double tap removes one page, not the next one too.
document.addEventListener("click", (event) => {
  const area = clipArea();
  const remove = event.target.closest("[data-import-clip-remove]");
  const clear = event.target.closest("[data-import-clip-clear]");
  if (!area || (!remove && !clear) || event.detail > 1) {
    return;
  }
  const photo = remove && clipPhotos[[...area.querySelectorAll("[data-import-clip-page]")].indexOf(remove.closest("[data-import-clip-page]"))];
  clipLater(() => {
    const shown = clipArea();
    if (!shown) {
      return;
    }
    if (remove) {
      const at = clipPhotos.indexOf(photo);
      if (at >= 0) {
        clipPhotos.splice(at, 1);
      }
    } else {
      clipPhotos.length = 0;
    }
    clipShow(shown, remove ? shown.dataset.removed : shown.dataset.cleared);
    shown.querySelector("[data-import-clip-box]").focus();
  });
});

// Passkeys (templates/components/button.html passkey_button, ADR 0063). The options are
// on the button already, so the browser's prompt opens straight from the tap: Safari refuses it
// after an await. The answer goes back as JSON; a failure brings fresh options.
document.addEventListener("click", async (event) => {
  const button = event.target.closest("[data-passkey]");
  if (!button) {
    return;
  }
  const message = document.getElementById(button.dataset.message);
  const say = (text) => {
    message.textContent = text;
    message.hidden = false;
  };
  const credentials = window.PublicKeyCredential;
  if (!credentials?.parseCreationOptionsFromJSON || !credentials?.parseRequestOptionsFromJSON) {
    say(button.dataset.unsupported);
    return;
  }
  if (!button.dataset.options) {
    say(button.dataset.failed);
    if (button.dataset.optionsFrom) {
      passkeyOptions(button);
    }
    return;
  }
  const options = JSON.parse(button.dataset.options);
  let credential;
  try {
    credential = button.dataset.passkey === "register"
      ? await navigator.credentials.create({ publicKey: credentials.parseCreationOptionsFromJSON(options) })
      : await navigator.credentials.get({ publicKey: credentials.parseRequestOptionsFromJSON(options) });
  } catch {
    say(button.dataset.failed);
    return;
  }
  const name = document.getElementById(button.dataset.nameField)?.value ?? "";
  const token = document.querySelector('meta[name="csrf-token"]')?.content ?? "";
  const response = await fetch(button.dataset.action, {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-CSRF-Token": token },
    body: JSON.stringify({ credential: credential.toJSON(), name }),
  }).catch(() => null);
  const answer = await response?.json().catch(() => null);
  if (answer?.redirect) {
    window.location.assign(answer.redirect);
    return;
  }
  if (answer?.options) {
    button.dataset.options = JSON.stringify(answer.options);
  }
  say(answer?.error ?? button.dataset.failed);
});

// The sign-in page comes without options, so showing it starts no session (ADR 0073): the
// button gets them here and cannot be tapped until they are in. When that fails, a tap
// says so and asks again.
const passkeyOptions = async (button) => {
  button.disabled = true;
  const token = document.querySelector('meta[name="csrf-token"]')?.content ?? "";
  const response = await fetch(button.dataset.optionsFrom, { method: "POST", headers: { "X-CSRF-Token": token } }).catch(() => null);
  const answer = await response?.json().catch(() => null);
  if (answer?.options) {
    button.dataset.options = JSON.stringify(answer.options);
  }
  button.disabled = false;
};
window.addEventListener("pageshow", () => document.querySelectorAll("[data-passkey][data-options-from]").forEach(passkeyOptions));

// "Uploading photos…" on the import page: the status line gets its text only while the
// upload runs, so a screen reader announces it then and not on page load.
const uploadingText = (event, on) => {
  if (event.detail.elt.id !== "import-form") {
    return;
  }
  const status = event.detail.elt.querySelector("[data-import-uploading]");
  if (status) {
    status.querySelector("[data-import-uploading-text]").textContent = on ? status.dataset.importUploading : "";
  }
};
document.addEventListener("htmx:beforeRequest", (event) => uploadingText(event, true));
document.addEventListener("htmx:afterRequest", (event) => {
  if (!event.detail.xhr?.getResponseHeader("HX-Redirect")) {
    uploadingText(event, false);
  }
});
