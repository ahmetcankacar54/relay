// The desktop stand-in: its own style and the module it shares with the phone.
import "./desktop.css";
import { greet } from "./shared";

document.getElementById("root")!.textContent = `${greet("desktop")} only`;
