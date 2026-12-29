"use strict";

// Optional theme toggle with system fallback and zero external dependencies.
const toggle = document.getElementById("theme-toggle");
if (toggle) {
    const root = document.documentElement;
    const darkMedia = window.matchMedia("(prefers-color-scheme: dark)");
    const currentTheme = () => root.dataset.theme || (darkMedia.matches ? "dark" : "light");

    function syncLabel() {
        const next = currentTheme() === "dark" ? "light" : "dark";
        toggle.setAttribute("aria-label", `Switch to ${next} theme`);
        toggle.title = `Switch to ${next} theme`;
    }

    toggle.addEventListener("click", () => {
        const next = currentTheme() === "dark" ? "light" : "dark";
        root.dataset.theme = next;
        try { localStorage.setItem("csxx-theme", next); } catch {}
        syncLabel();
    });
    darkMedia.addEventListener?.("change", syncLabel);
    syncLabel();
    toggle.hidden = false;
}

// Leave every recipe visible when scripting is unavailable.
const platform = navigator.userAgentData?.platform || navigator.platform;
const preferred = /Win/i.test(platform) ? "windows" : /Linux/i.test(platform) ? "linux" : "macos";

for (const group of document.querySelectorAll(".switch:not([data-docs])")) {
    const buttons = [...group.querySelectorAll("button")];
    const panels = buttons.map(button => document.getElementById(button.getAttribute("aria-controls")));

    function select(index) {
        buttons.forEach((button, i) => {
            button.setAttribute("aria-pressed", String(i === index));
            panels[i].hidden = i !== index;
        });
    }

    buttons.forEach((button, i) => {
        const heading = panels[i].querySelector("h3, h4");
        if (heading) heading.hidden = true;
        button.addEventListener("click", () => select(i));
    });
    select(Math.max(0, panels.findIndex(panel => panel.id === preferred)));
    group.hidden = false;
}

const docs = document.querySelector("[data-docs]");
if (docs) {
    // The installation guide always points at the current public installer pins.
    const links = [...document.querySelectorAll("[data-row] h3 a")].filter(a => a.href.startsWith(docs.dataset.docs));
    const paths = links.map(a => a.href.slice(docs.dataset.docs.length));
    const buttons = docs.querySelectorAll("button");
    buttons.forEach(button => button.addEventListener("click", () => {
        const root = button.dataset.main || docs.dataset.docs;
        links.forEach((a, i) => a.href = root + paths[i]);
        buttons.forEach(b => b.setAttribute("aria-pressed", String(b === button)));
    }));
    docs.hidden = false;
}

for (const pre of document.querySelectorAll("pre")) {
    const code = pre.querySelector("code");
    if (!code) continue;
    const area = document.createElement("div");
    area.className = "copy-area";
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = "Copy";
    const title = pre.closest("article, .steps > div")?.querySelector("h2, h3, h4");
    button.setAttribute("aria-label", "Copy " + (title?.textContent || code.textContent.split("\n")[0]));
    const status = document.createElement("output");
    pre.replaceWith(area);
    area.append(pre, button, status);

    let timer;
    button.addEventListener("click", async () => {
        clearTimeout(timer);
        try {
            await navigator.clipboard.writeText(code.textContent);
            button.textContent = "Copied";
            status.className = "success";
            status.textContent = "Copied to clipboard.";
        } catch {
            status.className = "";
            window.getSelection().selectAllChildren(code);
            status.textContent = "Text selected. Use your device’s Copy command.";
        }
        timer = setTimeout(() => {
            button.textContent = "Copy";
            status.textContent = "";
        }, 2500);
    });
}

for (const filters of document.querySelectorAll(".filters")) {
    const input = filters.querySelector("input");
    const select = filters.querySelector("select");
    const count = filters.querySelector("output");
    const items = Array.from(document.querySelectorAll("[data-row]"), node => ({
        node,
        text: (node.textContent + " " + (node.dataset.keywords || "")).toLowerCase()
    }));

    function filter() {
        const terms = input.value.toLowerCase().trim().split(/\s+/).filter(Boolean);
        let total = 0;
        for (const {node, text} of items) {
            const category = !select?.value || node.dataset.kind === select.value;
            node.hidden = !category || !terms.every(term => text.includes(term));
            if (!node.hidden) total += 1;
        }
        const limits = document.querySelector(".boundaries");
        if (limits) {
            limits.hidden = !limits.querySelector("tr[data-row]:not([hidden])");
            limits.open = Boolean(select?.value === "boundary" || input.value.trim());
            const scroll = document.querySelector(".scroll");
            if (scroll) scroll.hidden = !scroll.querySelector("tr[data-row]:not([hidden])");
        }
        count.textContent = total ? `${total} of ${items.length}` : "No results. Try another term.";
    }

    filters.hidden = false;
    filters.addEventListener("input", filter);
    filters.addEventListener("change", filter);
    filter();
}
