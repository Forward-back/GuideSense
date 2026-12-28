/**
 * GS_SESSION_TOKEN → GSIP 握手的 u64 token。
 * dev.mjs 发 32 位十六进制；native 侧 .parse::<u64>() 十进制。
 * 规则：纯数字按十进制；≤16 位十六进制按整值；更长按末 16 位截取（两侧都只看 GS_IPC_TOKEN，
 * 该换算只需在本进程内自洽）。非法值回退 0 并由连接必然被拒（可见的 rejected 而非静默）。
 */

export function tokenToU64(token: string): bigint {
	const t = token.trim();
	if (/^\d+$/.test(t)) {
		const v = BigInt(t);
		return v < 0n ? 0n : v % (0xffffffffffffffffn + 1n);
	}
	if (/^[0-9a-fA-F]{1,64}$/.test(t)) return BigInt(`0x${t.slice(-16)}`);
	return 0n;
}
