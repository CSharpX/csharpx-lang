"use strict";

// Leave every recipe visible when scripting is unavailable.
const platform = navigator.userAgentData?.platform || navigator.platform;
const preferred = /Win/i.test(platform) ? "windows" : /Linux/i.test(platform) ? "linux" : "macos";

for (const group of document.querySelectorAll(".switch")) {
    const buttons = [...group.querySelectorAll("button")];
    const panels = buttons.map(button => document.getElementById(button.getAttribute("aria-controls")));

    function select(index) {
        buttons.forEach((button, i) => {
            button.setAttribute("aria-pressed", String(i === index));
            panels[i].hidden = i !== index;
        });
    }

    buttons.forEach((button, i) => {
        panels[i].querySelector("h3, h4").hidden = true;
        button.addEventListener("click", () => select(i));
    });
    select(Math.max(0, panels.findIndex(panel => panel.id === preferred)));
    group.hidden = false;
}

for (const pre of document.querySelectorAll("pre")) {
    const code = pre.querySelector("code");
    const area = document.createElement("div");
    area.className = "copy-area";
    const button = document.createElement("button");
    button.textContent = "Copy";
    button.setAttribute("aria-label", "Copy " + pre.parentElement.closest("article, .steps > div").querySelector("h3, h4").textContent);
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
        }, 3000);
    });
}
