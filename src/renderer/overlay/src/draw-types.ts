/** draw.ts 用的本地类型（与 guide.d.ts 的 Gd* 结构同源；d.ts 文件不进 import 图，显式再导出）。 */

export interface GdPoint {
	x: number;
	y: number;
}

export interface GdAnnotation {
	id: string;
	tool: string;
	points: GdPoint[];
	color: string;
	lineWidth: number;
	text?: string;
	fontSize?: number;
	createdAt: number;
}
