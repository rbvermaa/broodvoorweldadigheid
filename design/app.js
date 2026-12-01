"use strict";

// Pages with forms render <meta name="csrf-token">; HTMX requests send it as a header.
document.addEventListener("htmx:configRequest", (event) => {
  const token = document.querySelector('meta[name="csrf-token"]');
  if (token) {
    event.detail.headers["X-CSRF-Token"] = token.content;
  }
});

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

// The recipe import review (templates/staff/recipe_import_task.html): role and hydration
// count only for a new ingredient; a chosen ingredient shows its own role.
const importLine = (line) => {
  const choice = line.querySelector("[data-import-choice]");
  const role = line.querySelector("[data-import-role]");
  const fresh = choice.value === "new";
  line.querySelector("[data-import-role-text]").textContent = fresh ? "" : choice.selectedOptions[0]?.dataset.role ?? "";
  const hydration = line.querySelector("[data-import-hydration]");
  for (const [field, shown] of [[role, fresh], [hydration, fresh && role.value === "starter"]]) {
    field.hidden = !shown;
    line.querySelector(`label[for="${field.id}"]`).hidden = !shown;
  }
};
document.addEventListener("change", (event) => {
  const line = event.target.closest?.("[data-import-line]");
  if (line) {
    importLine(line);
  }
});
// A reload can bring back the chosen values without a change event.
window.addEventListener("pageshow", () => document.querySelectorAll("[data-import-line]").forEach(importLine));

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
