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
const plainKey = (event) => !typing(event) && !event.ctrlKey && !event.metaKey && !event.altKey && !event.defaultPrevented;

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
const sent = new WeakMap();
const values = (form) => new URLSearchParams(new FormData(form)).toString();
document.addEventListener("htmx:beforeRequest", (event) => {
  const form = event.detail.elt;
  if (form.matches?.("[data-autosave]")) {
    sent.set(form, values(form));
    document.getElementById(`toast-${form.id}`)?.remove();
  }
});
document.addEventListener("htmx:beforeSwap", (event) => {
  const form = event.detail.elt;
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
