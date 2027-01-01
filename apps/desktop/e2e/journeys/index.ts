// Every journey, in the plan's order.

import type { Journey } from "./journey.ts";
import { J20 } from "./profiles.ts";
import { J16, J19, J3, J4, J5, J6, J7, J8 } from "./session.ts";
import { J1, J13, J14, J15, J21 } from "./shell.ts";
import { J22, J23, J24 } from "./voice.ts";
import { J10, J12, J12b, J12c, J2 } from "./windows.ts";
import { J11, J9 } from "./work.ts";
import { J25, J26 } from "./workflows.ts";

export const JOURNEYS: Journey[] = [J1, J2, J3, J4, J5, J6, J7, J8, J9, J10, J11, J12, J12b, J12c, J13, J14, J15, J16, J19, J20, J21, J22, J23, J24, J25, J26];

export { J3, J5, J10, J13 };
