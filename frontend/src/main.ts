/*
 * Copyright (C) 2026 Lachlan
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU Affero General Public License as
 * published by the Free Software Foundation, either version 3 of the
 * License, or (at your option) any later version.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU Affero General Public License for more details.
 *
 * You should have received a copy of the GNU Affero General Public License
 * along with this program.  If not, see <https://www.gnu.org/licenses/>.
 */

import {Terminal} from "@xterm/xterm";
import {FitAddon} from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";

// Setup stuff
const app = document.querySelector<HTMLDivElement>("#app");
if (!app) throw new Error("App element not found");

app.style.width = "100vw";
app.style.height = "100vh";
app.style.margin = "0";
app.style.background = "#111";

const termContainer = document.createElement("div");
termContainer.style.width = "100%";
termContainer.style.height = "100%";
app.appendChild(termContainer);

const term = new Terminal({
    fontSize: 18,
    cursorBlink: false,
    convertEol: true,
})

const fitAddon = new FitAddon();
term.loadAddon(fitAddon);

term.open(termContainer);
fitAddon.fit();

// Check for small screens
let mobile_ack

const url = new URL(window.location.href);
const params = url.searchParams;
let cols = term.cols;

if (params.has("mobile_ack")) {
    mobile_ack = true
} else mobile_ack = cols > 86;


// Try connect
if (mobile_ack) {
    try {
        const response =
            await fetch(
                "/api/session",
                {
                    method: "POST",
                }
            );
        if (!response.ok) {
            term.reset()
            term.clear()
            term.writeln(`Unable to connect to the server - HTTP Error ${response.status}, ${response.statusText}`);
            //noinspection ExceptionCaughtLocallyJS
            throw new Error(`HTTP Error ${response.status} on connect to session server.`)
        }
        const data =
            await response.json();
        const sessionId =
            data.session_id;

        const protocol = window.location.protocol === "https:" ? "wss" : "ws";
        const host = window.location.host;

        const ws = new WebSocket(`${protocol}://${host}/api/ws/${sessionId}`);
        ws.binaryType = "arraybuffer";

        ws.onopen = () => {
            console.log("Connected to TUI backend :yayayayayay:");
            ws.send(JSON.stringify({type: "ready"}));

            const cols = term.cols;
            const rows = term.rows;

            const msg = JSON.stringify({
                type: "resize",
                cols,
                rows
            });

            console.debug(`sent initial resize event: ${msg}`);
            ws.send(msg);
        };

        ws.onmessage = (event) => {
            if (typeof event.data === "string") {
                try {
                    const message = JSON.parse(event.data) as {
                        type?: string;
                        data?: {url?: string};
                    };
                    const url = message.data?.url;
                    if (message.type === "open_url" && typeof url === "string") {
                        const target = new URL(url);
                        if (target.protocol === "https:" || target.protocol === "mailto:") {
                            window.open(target.href, '_blank', 'noopener,noreferrer');
                        }
                    }
                } catch (error) {
                    console.warn("Ignoring invalid server control message", error);
                }
                return;
            }
            const data = new Uint8Array(event.data);
            console.debug(`Received message from server: ${data.length}`);
            term.write(data);
        }

        ws.onclose = () => {
            term.reset()
            term.clear()
            console.warn(`Connection Closed`);
            term.writeln(`Connection Closed`);
        }

        ws.onerror = (error) => {
            term.reset()
            term.clear()
            console.error(`WebSocket connection Error: ${error}`);
            term.writeln(`Connection Error. Please refresh the page.`);
        }

        window.addEventListener("resize", () => {
            fitAddon.fit();

            const cols = term.cols;
            const rows = term.rows;

            const msg = JSON.stringify({
                type: "resize",
                cols,
                rows
            });

            console.debug(`sent resize event: ${msg}`);
            ws.send(msg);
        });

        term.onKey((e) => {
            let key = e.domEvent.key
            if (!key) return;
            switch (key) {
                case "r":
                    fitAddon.fit();
                    const cols = term.cols;
                    const rows = term.rows;

                    const r_msg = JSON.stringify({
                        type: "resize",
                        cols,
                        rows
                    });

                    console.log(`manually sent resize event: ${r_msg}`);
                    ws.send(r_msg);
                    break;
                case "q":
                    ws.close();
                    break;
                default:
                    const msg = JSON.stringify({
                        type: "key",
                        key: key
                    });
                    ws.send(msg);
                    console.debug(`sent key event: ${msg}`);
            }
        })
    } catch (e) {
        term.reset()
        term.clear()
        console.error(`An error occurred: ${e}`);
        term.writeln("An error occurred. Please check the console for more info.");
    }
} else {
    term.writeln("Small screen detected!")
    term.writeln("This app does not support mobile devices or devices with small screens. It may not work well without a hardware keyboard, and some UI elements may not render properly")
    term.writeln("Press any key to continue...")
    term.writeln("\x1b[3mHint: You may use \"h\" and \"l\" as replacements for the left and right keys respectively!\x1b[0m")

    term.onData(_ => {
        const url = new URL(window.location.href);
        url.searchParams.set("mobile_ack", "true");
        window.location.href = url.toString();
    })
}
