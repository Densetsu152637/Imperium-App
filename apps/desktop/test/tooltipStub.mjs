// Stands in for components/Tooltip in a server render, where a closed tooltip draws no text: it
// writes the text it was given around its element, so a test can read it.
import { createElement } from "react";

export const Tooltip = ({ text, children }) => createElement("span", { "data-tooltip": text }, children);
