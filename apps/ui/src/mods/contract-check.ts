// Compile-time check, never imported: the types a mod author sees (`kops.d.ts`, generated) and the types
// the host uses must agree. `tsc -p .` fails here when one drifts from the other.

import type * as K from "./kops";
import type * as C from "./capabilities";
import type { ModInstance } from "./manager";

type Same<A, B> = [A] extends [B] ? ([B] extends [A] ? true : never) : never;

export const sameSearchHit: Same<K.SearchHit, C.SearchHit> = true;
export const sameRecord: Same<K.RecordView, C.RecordView> = true;
export const sameFileInfo: Same<K.FileInfo, C.FileInfo> = true;
export const sameFileText: Same<K.FileText, C.FileText> = true;
export const sameAnswer: Same<K.Answer, C.Answer> = true;
/** An instance written against kops.d.ts is an instance the manager accepts. */
export const instanceFits = (x: K.ModInstance): ModInstance => x;
