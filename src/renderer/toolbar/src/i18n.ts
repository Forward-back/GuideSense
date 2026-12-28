/**
 * translate 在键缺失时抛异常——骨架 UI 不能因此白屏，这里包一层回退到键名。
 * （真正的缺键补齐属后续任务；双语键集一致性由 tests/unit/i18n.test.ts 守住。）
 */

import { translate, type Locale, type MessageKey } from "@guidesense/shared";

export function tr(locale: Locale, key: MessageKey): string {
	try {
		return translate(locale, key);
	} catch {
		return key;
	}
}
