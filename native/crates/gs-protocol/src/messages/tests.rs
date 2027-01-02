use crate::kind::MsgKind;

use super::*;

/// 每个上行变体：tag 字符串必须等于 MsgKind::wire_name()（单一事实源抽查）。
#[test]
fn inbound_tag_matches_wire_name() {
    let cases = [
        (
            SidecarInbound::Hello(Hello {
                protocol_version: 1,
                app_version: "x".into(),
                pid: 1,
                settings: serde_json::json!({}),
            }),
            MsgKind::Hello,
        ),
        (
            SidecarInbound::ConfigUpdate(ConfigUpdate {
                version: 1,
                config: serde_json::json!({"a":1}),
            }),
            MsgKind::ConfigUpdate,
        ),
        (
            SidecarInbound::MasterSet(MasterSet { enabled: true }),
            MsgKind::MasterSet,
        ),
        (
            SidecarInbound::MagnifierSet(MagnifierSet {
                enabled: true,
                zoom: 1.75,
                width: 280.0,
                height: 210.0,
            }),
            MsgKind::MagnifierSet,
        ),
        (
            SidecarInbound::FxSet(FxSet {
                highlight_ring: true,
                spotlight: false,
                ripple: true,
            }),
            MsgKind::FxSet,
        ),
        (
            SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: false }),
            MsgKind::ZoomEnabledSet,
        ),
        (SidecarInbound::ZoomReset(ZoomReset {}), MsgKind::ZoomReset),
        (
            SidecarInbound::FxStyleParams(FxStyleParams {
                params: serde_json::json!({}),
                error: None,
            }),
            MsgKind::FxStyleParams,
        ),
        (
            SidecarInbound::ShapeSet(ShapeSet {
                target: ShapeTarget::Magnifier,
                shape: Some(ShapeSpec {
                    kind: ShapeKind::Star,
                    corner_radius_logical: 0.0,
                    star_points: 5,
                    star_inner_ratio: 0.45,
                    vertices: vec![],
                }),
            }),
            MsgKind::ShapeSet,
        ),
        (
            SidecarInbound::ShapeSet(ShapeSet {
                target: ShapeTarget::Spotlight,
                shape: None,
            }),
            MsgKind::ShapeSet,
        ),
        (
            SidecarInbound::AnnotationAddAnchor(AnnotationAddAnchor {
                annotation_id: "a".into(),
                anchor_point: Point2d { x: 1.0, y: 2.0 },
                display_id: 0,
            }),
            MsgKind::AnnotationAddAnchor,
        ),
        (
            SidecarInbound::AnnotationReleaseAnchor(AnnotationReleaseAnchor {
                annotation_id: "a".into(),
            }),
            MsgKind::AnnotationReleaseAnchor,
        ),
        (
            SidecarInbound::AnnotationRestoreAnchor(AnnotationRestoreAnchor {
                annotation_id: "a".into(),
            }),
            MsgKind::AnnotationRestoreAnchor,
        ),
        (
            SidecarInbound::AnnotationClear(AnnotationClear {}),
            MsgKind::AnnotationClear,
        ),
        (
            SidecarInbound::SessionEnd(SessionEnd {}),
            MsgKind::SessionEnd,
        ),
        (
            SidecarInbound::AnnotationRenderSync(AnnotationRenderSync {
                seq: 3,
                annotations: vec![],
            }),
            MsgKind::AnnotationRenderSync,
        ),
        (
            SidecarInbound::InputTextFocusSet(InputTextFocusSet { focused: true }),
            MsgKind::InputTextFocusSet,
        ),
        (
            SidecarInbound::WindowsRegister(WindowsRegister {
                windows: vec![],
                demo_display_id: None,
            }),
            MsgKind::WindowsRegister,
        ),
        (
            SidecarInbound::Shutdown(Shutdown { reason: None }),
            MsgKind::Shutdown,
        ),
    ];
    for (msg, kind) in cases {
        assert_eq!(msg.msg_kind(), kind);
        let v: serde_json::Value = serde_json::to_value(&msg).unwrap();
        assert_eq!(v["kind"].as_str(), Some(kind.wire_name()), "{kind:?}");
        // 往返无损
        let back: SidecarInbound = serde_json::from_value(v).unwrap();
        assert_eq!(back, msg);
    }
}

/// `ShapeKind` 的 wire 串与 `ShapeSpec` 的字段名在 TS 侧是**手写镜像**
/// （`src/main/src/sidecar/types.ts` 的 `ShapeSpecBody`，该文件口径不 import 生成物），
/// 漂移只会在运行时表现为 `InvalidJson`，故在真相源一侧钉死。
#[test]
fn shape_wire_strings_locked() {
    let kinds = [
        (ShapeKind::Rect, "rect"),
        (ShapeKind::RoundRect, "roundRect"),
        (ShapeKind::Circle, "circle"),
        (ShapeKind::Ellipse, "ellipse"),
        (ShapeKind::Star, "star"),
        (ShapeKind::Heart, "heart"),
        (ShapeKind::Polygon, "polygon"),
    ];
    for (k, want) in kinds {
        assert_eq!(serde_json::to_value(k).unwrap(), serde_json::json!(want), "{k:?}");
    }
    let s = ShapeSpec {
        kind: ShapeKind::Circle,
        corner_radius_logical: 16.0,
        star_points: 5,
        star_inner_ratio: 0.45,
        vertices: vec![0.0, 1.0],
    };
    assert_eq!(
        serde_json::to_value(&s).unwrap(),
        // 数值一律按 f32 落地再升 f64 比对：`0.45` 经 f32 是 0.44999998807907104，
        // 写十进制字面量会让本测永远红（TS 侧同理，别按 `=== 0.45` 校验回读值）。
        serde_json::json!({
            "kind": "circle",
            "cornerRadiusLogical": 16.0_f32 as f64,
            "starPoints": 5,
            "starInnerRatio": 0.45_f32 as f64,
            "vertices": [0.0_f32 as f64, 1.0_f32 as f64],
        })
    );
    // 复位路径：`shape: null` 必须解成 `None`（控制面靠它清掉自定义形状）。
    let back: ShapeSet =
        serde_json::from_value(serde_json::json!({ "target": "spotlight", "shape": null }))
            .unwrap();
    assert!(back.shape.is_none(), "null 要解成 None，不能悄悄回默认形状");
    assert_eq!(back.target, ShapeTarget::Spotlight);
}

/// 下行联合同样锁 tag；并确认 ViewState wire 取值是 §9.3 的产品态。
#[test]
fn outbound_tag_and_view_state_wire() {
    let h = SidecarOutbound::Health(Health {
        uptime_ms: 5,
        reply_to: Some(1),
        view_state: ViewState::Hold,
        frames_emitted: 60,
        render_sync_seq: 1,
        render_sync_count: 1,
        config_version: 1,
        input_hooks: true,
    });
    let v: serde_json::Value = serde_json::to_value(&h).unwrap();
    assert_eq!(v["kind"].as_str(), Some("health"));
    assert_eq!(v["viewState"].as_str(), Some("HOLD"));
    // 批 3：钩子在场位（camelCase 线名由 Main 的 inputHooks 消费侧依赖）
    assert_eq!(v["inputHooks"].as_bool(), Some(true));
    let back: SidecarOutbound = serde_json::from_value(v).unwrap();
    assert_eq!(back, h);

    // 批 5C C2.5：聚光层上屏边沿（线名/tag 与 MsgKind 表一致，Main 侧按 shown/gen 消费）
    let s = SidecarOutbound::FxSpotShown(FxSpotShown { shown: true, gen: 7 });
    assert_eq!(s.msg_kind(), MsgKind::FxSpotShown);
    assert_eq!(MsgKind::FxSpotShown.code(), 0x8A);
    let sv: serde_json::Value = serde_json::to_value(&s).unwrap();
    assert_eq!(sv["kind"].as_str(), Some("fx.spot.shown"));
    assert_eq!(sv["shown"].as_bool(), Some(true));
    assert_eq!(sv["gen"].as_u64(), Some(7));
    assert_eq!(serde_json::from_value::<SidecarOutbound>(sv).unwrap(), s);

    // §9.3 zoom.state 的四个取值必须逐字出现
    let names = [
        serde_json::to_value(ViewState::Idle).unwrap(),
        serde_json::to_value(ViewState::ZoomIn).unwrap(),
        serde_json::to_value(ViewState::Hold).unwrap(),
        serde_json::to_value(ViewState::ZoomOut).unwrap(),
    ];
    let strs: Vec<&str> = names.iter().map(|n| n.as_str().unwrap()).collect();
    assert_eq!(strs, ["IDLE", "ZOOM_IN", "HOLD", "ZOOM_OUT"]);

    // 锚点状态（§7.2）
    let a = serde_json::to_value(AnchorState::HiddenOutOfView).unwrap();
    assert_eq!(a.as_str(), Some("HIDDEN_OUT_OF_VIEW"));

    // 错误码是稳定字符串
    let e = serde_json::to_value(ErrorCode::PayloadTooLarge).unwrap();
    assert_eq!(e.as_str(), Some("PAYLOAD_TOO_LARGE"));
}

/// camelCase 字段名抽查（TS/Electron 侧按这些名字消费，不能回退 snake_case）。
#[test]
fn field_names_are_camel_case() {
    let v = serde_json::to_value(AnnotationRenderSync {
        seq: 1,
        annotations: vec![RenderAnnotation {
            annotation_id: "n1".into(),
            kind: GeometryKind::Arrow,
            points: vec![Point2d { x: 0.0, y: 0.0 }, Point2d { x: 3.0, y: 4.0 }],
            color: "#ff0000".into(),
            line_width: 2.5,
            text: Some("看这里".into()),
        }],
    })
    .unwrap();
    let ann = &v["annotations"][0];
    assert!(ann.get("annotationId").is_some());
    assert!(ann.get("lineWidth").is_some());
    assert!(v.get("seq").is_some());
}
