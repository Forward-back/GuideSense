/**
 * translate 在键缺失时抛异常——骨架 UI 不能因此白屏，这里包一层回退到键名。
 * （真正的缺键补齐属后续任务；双语键集一致性由 tests/unit/i18n.test.ts 守住。）
 */

import { degradeLabel, sidecarStatusLabel, stageSourceLabel, translate, type Locale, type MessageKey } from "@guidesense/shared";

export function tr(locale: Locale, key: MessageKey): string {
	try {
		return translate(locale, key);
	} catch {
		return key;
	}
}

// 降级条目与侧车状态的文案映射在 shared（degradeLabel / sidecarStatusLabel）：那是纯 locale
// 逻辑，放渲染层主进程与设置页都用不上，而且进不了 vitest 快测面——tests/unit 与 renderer
// 属不同 tsconfig 项目，跨项目 import 会被 composite 拦。这里再导出，App 的导入点不变。
// 批 6E 的 stageSourceLabel（舞台源标签两态 + 失效原因裁决）同一条理由：它是纯裁决函数，
// 放在本包就落在 vitest.config.ts 的 include 之外，只能靠真机肉眼验，那是最贵也最容易漏的验法。
// mirrorZoom 不复用 planB：Plan B 单窗口回退是批 6 的事，现在发生 mirrorZoom 降级只是「不可用」。
export { degradeLabel, sidecarStatusLabel, stageSourceLabel };
