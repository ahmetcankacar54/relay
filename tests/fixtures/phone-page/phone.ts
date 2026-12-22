// The phone stand-in: a style with a font, a module the desktop shares, and a lazy module.
import "./phone.css";
import { greet } from "./shared";

document.getElementById("root")!.textContent = greet("phone");
void import("./lazy").then(({ later }) => later());
