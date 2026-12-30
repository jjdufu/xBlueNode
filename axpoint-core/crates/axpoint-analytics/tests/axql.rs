//! Unit and in-memory `DuckDB` execution tests for Step 27 `AxQL` ontology compiler,
//! cross-tier 1:1 folding, `SUM_BY_ENTITY` fanout guard, `MATCH_KNOWLEDGE` pushdown,
//! and dynamic state visibility (`05-STEP27` §27.2).

use std::collections::{BTreeMap, BTreeSet};

use axpoint_analytics::{
    AxqlCompilePlan, CatalogDatasetEntry, CatalogLiveTable, QueryParamSpec, RegisteredViewSpec,
    TenantCatalog, compile_axql_query, execute_axql_conn, extract_axql_knowledge_requests,
    register_mask_udfs,
};
use axpoint_domain::AppError;
use axpoint_domain::analytics::AxqlQueryRequest;
use axpoint_domain::axhub::ColumnMeta;
use axpoint_domain::enums::{
    Cardinality, DataType, MappingSourceMode, MaskRule, Permission, PiiCategory, RowPolicyMode,
    SemanticLayerTier, Sensitivity,
};
use axpoint_domain::guard::{
    ColumnPolicyRecord, GuardPrincipalProfile, NodeTypePolicySpec, PolicyContext, PolicyTargetKind,
    RowPolicyRecord, SubjectSelector, UserAccountStatus,
};
use axpoint_domain::studio::{
    EdgeTypeSpec, LinkDirection, MappingGeoSpec, MappingLinkSpec, MappingMode, MappingSpec,
    NodeTypeSpec, OnSourceDelete, PropertyKind, PropertySpec, SchemaDoc,
};
use axpoint_security::row_policy::{
    EdgeTypePolicyInput, insert_edge_policy, resolve_edge_type_policy,
};
use chrono::Utc;
use duckdb::Connection;
use serde_json::json;
use uuid::Uuid;

fn make_prop(
    name: &str,
    data_type: DataType,
    kind: PropertyKind,
    pii: PiiCategory,
) -> PropertySpec {
    PropertySpec {
        name: String::from(name),
        display_name: String::from(name),
        data_type,
        kind,
        pii_category: pii,
        ..PropertySpec::default()
    }
}

fn step27_schema_doc(with_mappings: bool) -> SchemaDoc {
    let warehouse = NodeTypeSpec {
        name: String::from("Step27Warehouse"),
        display_name: String::from("测试仓库"),
        semantic_layer_tier: Some(SemanticLayerTier::StaticFact),
        properties: vec![
            make_prop(
                "region",
                DataType::String,
                PropertyKind::Attribute,
                PiiCategory::None,
            ),
            make_prop(
                "phone",
                DataType::String,
                PropertyKind::Attribute,
                PiiCategory::Phone,
            ),
            make_prop(
                "inventory",
                DataType::Float64,
                PropertyKind::Metric,
                PiiCategory::None,
            ),
        ],
        ..NodeTypeSpec::default()
    };
    let order = NodeTypeSpec {
        name: String::from("Step27Order"),
        display_name: String::from("测试订单"),
        semantic_layer_tier: Some(SemanticLayerTier::EventDynamic),
        properties: vec![make_prop(
            "amount",
            DataType::Float64,
            PropertyKind::Metric,
            PiiCategory::None,
        )],
        ..NodeTypeSpec::default()
    };
    let fulfills = EdgeTypeSpec {
        name: String::from("STEP27_FULFILLS"),
        src_type_name: String::from("Step27Warehouse"),
        dst_type_name: String::from("Step27Order"),
        cardinality: Cardinality::OneToMany,
        ..EdgeTypeSpec::default()
    };

    let mappings = if with_mappings {
        vec![
            MappingSpec {
                name: String::from("map_warehouses"),
                dataset: String::from("warehouses"),
                node_type: String::from("Step27Warehouse"),
                key_column: String::from("wh_code"),
                title: String::from("{wh_code}"),
                filter: None,
                attributes: BTreeMap::from([
                    (String::from("region"), String::from("region")),
                    (String::from("phone"), String::from("phone")),
                ]),
                metrics: BTreeMap::from([(String::from("inventory"), String::from("inventory"))]),
                metric_time_column: None,
                geo: MappingGeoSpec::default(),
                links: Vec::new(),
                on_source_delete: OnSourceDelete::default(),
                mode: MappingMode::default(),
                ..Default::default()
            },
            MappingSpec {
                name: String::from("map_orders"),
                dataset: String::from("orders"),
                node_type: String::from("Step27Order"),
                key_column: String::from("order_id"),
                title: String::from("{order_id}"),
                filter: None,
                attributes: BTreeMap::new(),
                metrics: BTreeMap::from([(String::from("amount"), String::from("amount"))]),
                metric_time_column: None,
                geo: MappingGeoSpec::default(),
                links: vec![MappingLinkSpec {
                    link_type: String::from("STEP27_FULFILLS"),
                    direction: LinkDirection::In,
                    target_type: String::from("Step27Warehouse"),
                    target_key_column: String::from("wh_code"),
                    weight_column: None,
                    create_missing_target: false,
                }],
                on_source_delete: OnSourceDelete::default(),
                mode: MappingMode::default(),
                ..Default::default()
            },
        ]
    } else {
        Vec::new()
    };

    SchemaDoc {
        node_types: vec![warehouse, order],
        edge_types: vec![fulfills],
        mappings,
    }
}

fn setup_ax_views_duckdb() -> Result<(Connection, Uuid, Uuid), AppError> {
    let conn = Connection::open_in_memory()
        .map_err(|e| AppError::Database(format!("open_in_memory: {e}")))?;
    register_mask_udfs(&conn, "default", None)?;
    let w1_id = Uuid::new_v4();
    let w2_id = Uuid::new_v4();
    let o1_id = Uuid::new_v4();
    let o2_id = Uuid::new_v4();
    let l1_id = Uuid::new_v4();
    let l2_id = Uuid::new_v4();

    let sql = format!(
        "CREATE SCHEMA ax;
         CREATE TABLE ax.nodes (
             id VARCHAR, type_name VARCHAR, node_key VARCHAR, title VARCHAR,
             properties VARCHAR, metrics VARCHAR, geo_lng DOUBLE, geo_lat DOUBLE, updated_at TIMESTAMPTZ
         );
         CREATE TABLE ax.links (
             id VARCHAR, link_type VARCHAR, src_node_id VARCHAR, dst_node_id VARCHAR,
             weight DOUBLE, properties VARCHAR
         );
         INSERT INTO ax.nodes VALUES
             ('{w1_id}', 'Step27Warehouse', 'W-27-1', '华东一号仓', '{{\"region\":\"east\",\"phone\":\"13812345678\"}}', '{{\"inventory\":500}}', NULL, NULL, CURRENT_TIMESTAMP),
             ('{w2_id}', 'Step27Warehouse', 'W-27-2', '华南二号仓', '{{\"region\":\"south\",\"phone\":\"13987654321\"}}', '{{\"inventory\":60}}', NULL, NULL, CURRENT_TIMESTAMP),
             ('{o1_id}', 'Step27Order', 'O-27-1', '订单一', '{{}}', '{{\"amount\":120}}', NULL, NULL, CURRENT_TIMESTAMP),
             ('{o2_id}', 'Step27Order', 'O-27-2', '订单二', '{{}}', '{{\"amount\":180}}', NULL, NULL, CURRENT_TIMESTAMP);
         INSERT INTO ax.links VALUES
             ('{l1_id}', 'STEP27_FULFILLS', '{w1_id}', '{o1_id}', 1.0, '{{}}'),
             ('{l2_id}', 'STEP27_FULFILLS', '{w1_id}', '{o2_id}', 1.0, '{{}}');"
    );
    conn.execute_batch(&sql)
        .map_err(|e| AppError::Database(format!("seed ax views: {e}")))?;
    Ok((conn, w1_id, w2_id))
}

#[test]
fn axql_rejects_unmapped_symbols_and_ungrounded_joins() {
    let schema = step27_schema_doc(false);
    let catalog = TenantCatalog::new("default");

    let bad_prop = AxqlQueryRequest {
        axql: String::from("SELECT w.non_existent_prop FROM OBJECT(Step27Warehouse) w"),
        ..AxqlQueryRequest::default()
    };
    let err1 = compile_axql_query(&bad_prop, &schema, &catalog, None, false, &BTreeMap::new());
    assert!(matches!(err1, Err(ref e) if e.error_code() == "AXQL_UNMAPPED_SYMBOL"));

    let bad_type = AxqlQueryRequest {
        axql: String::from("SELECT x.node_key FROM OBJECT(UnknownType) x"),
        ..AxqlQueryRequest::default()
    };
    let err2 = compile_axql_query(&bad_type, &schema, &catalog, None, false, &BTreeMap::new());
    assert!(matches!(err2, Err(ref e) if e.error_code() == "AXQL_UNMAPPED_SYMBOL"));

    let bad_edge = AxqlQueryRequest {
        axql: String::from(
            "SELECT w.node_key FROM MATCH (w:Step27Warehouse)-[:FAKE_EDGE]->(o:Step27Order)",
        ),
        ..AxqlQueryRequest::default()
    };
    let err3 = compile_axql_query(&bad_edge, &schema, &catalog, None, false, &BTreeMap::new());
    assert!(matches!(err3, Err(ref e) if e.error_code() == "JOIN_PATH_UNGROUNDED"));

    let manual_join = AxqlQueryRequest {
        axql: String::from(
            "SELECT w.node_key FROM Step27Warehouse w JOIN Step27Order o ON w.id = o.id",
        ),
        ..AxqlQueryRequest::default()
    };
    let err4 = compile_axql_query(
        &manual_join,
        &schema,
        &catalog,
        None,
        false,
        &BTreeMap::new(),
    );
    assert!(matches!(err4, Err(ref e) if e.error_code() == "JOIN_PATH_UNGROUNDED"));
}

#[test]
fn axql_object_cross_tier_folding_and_sum_by_entity_prevent_fanout() -> Result<(), AppError> {
    let (conn, _, _) = setup_ax_views_duckdb()?;
    let schema = step27_schema_doc(false);
    let catalog = TenantCatalog::new("default");

    let obj_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT w.node_key, w.region, w.phone, w.inventory, w.amount \
             FROM OBJECT(Step27Warehouse) w WHERE w.node_key = 'W-27-1'",
        ),
        ..AxqlQueryRequest::default()
    };
    let obj_resp = execute_axql_conn(
        &conn,
        &obj_req,
        &schema,
        &catalog,
        None,
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(obj_resp.result.row_count, 1);
    assert!(obj_resp.plan.fanout_protected);
    let row0 = obj_resp
        .result
        .rows
        .first()
        .ok_or_else(|| AppError::Config(String::from("missing row0")))?;
    assert_eq!(
        row0.get("inventory").and_then(serde_json::Value::as_f64),
        Some(500.0)
    );
    assert_eq!(
        row0.get("amount").and_then(serde_json::Value::as_f64),
        Some(300.0)
    );
    let masked_phone = row0
        .get("phone")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    assert_ne!(masked_phone, "13812345678");
    assert!(masked_phone.contains('*'));

    let match_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT SUM_BY_ENTITY(w.inventory BY w) AS exact_inv, \
                    AVG_BY_ENTITY(w.inventory BY w) AS avg_inv, \
                    COUNT(o.node_key) AS order_cnt, \
                    SUM(o.amount) AS total_amt \
             FROM MATCH (w:Step27Warehouse)-[:STEP27_FULFILLS]->(o:Step27Order) \
             WHERE w.node_key = 'W-27-1'",
        ),
        ..AxqlQueryRequest::default()
    };
    let match_resp = execute_axql_conn(
        &conn,
        &match_req,
        &schema,
        &catalog,
        None,
        false,
        &BTreeMap::new(),
    )?;
    assert!(match_resp.plan.fanout_protected);
    assert_eq!(match_resp.plan.dedup_entities, vec![String::from("w")]);
    let mrow = match_resp
        .result
        .rows
        .first()
        .ok_or_else(|| AppError::Config(String::from("missing match row")))?;
    assert_eq!(
        mrow.get("exact_inv").and_then(serde_json::Value::as_f64),
        Some(500.0)
    );
    assert_eq!(
        mrow.get("avg_inv").and_then(serde_json::Value::as_f64),
        Some(500.0)
    );
    assert_eq!(
        mrow.get("order_cnt").and_then(serde_json::Value::as_i64),
        Some(2)
    );
    assert_eq!(
        mrow.get("total_amt").and_then(serde_json::Value::as_f64),
        Some(300.0)
    );
    Ok(())
}

#[test]
fn axql_mapped_ducklake_datasets_fold_1_to_n_child_metrics_without_inflation()
-> Result<(), AppError> {
    let conn = Connection::open_in_memory()
        .map_err(|e| AppError::Database(format!("open_in_memory: {e}")))?;
    register_mask_udfs(&conn, "default", None)?;
    conn.execute_batch(
        "ATTACH ':memory:' AS lake;
         CREATE SCHEMA lake.\"tenant_default\";
         CREATE TABLE lake.\"tenant_default\".\"warehouses\" (
             wh_code VARCHAR, region VARCHAR, phone VARCHAR, inventory DOUBLE
         );
         CREATE TABLE lake.\"tenant_default\".\"orders\" (
             order_id VARCHAR, wh_code VARCHAR, amount DOUBLE
         );
         INSERT INTO lake.\"tenant_default\".\"warehouses\" VALUES ('W-1', 'east', '13800001111', 500.0);
         INSERT INTO lake.\"tenant_default\".\"orders\" VALUES ('O-1', 'W-1', 120.0), ('O-2', 'W-1', 180.0);",
    )
    .map_err(|e| AppError::Database(format!("seed lake tables: {e}")))?;

    let wh_id = Uuid::new_v4();
    let ord_id = Uuid::new_v4();
    let mut wh_ds = CatalogDatasetEntry::simple(wh_id, "warehouses", "warehouses");
    wh_ds.columns.insert(
        String::from("phone"),
        ColumnMeta {
            dataset_id: wh_id,
            column_name: String::from("phone"),
            data_type: DataType::String,
            pii_category: PiiCategory::Phone,
            pii_confirmed: true,
            description: String::new(),
            business_term: String::new(),
            unit: String::new(),
            ordinal: 2,
        },
    );
    let ord_ds = CatalogDatasetEntry::simple(ord_id, "orders", "orders");
    let catalog = TenantCatalog::new("default")
        .with_dataset(wh_ds)
        .with_dataset(ord_ds);
    let mut schema = step27_schema_doc(true);
    for nt in &mut schema.node_types {
        for prop in &mut nt.properties {
            prop.pii_category = PiiCategory::None;
        }
    }

    let req = AxqlQueryRequest {
        axql: String::from(
            "SELECT w.node_key, w.phone, w.inventory, w.amount FROM OBJECT(Step27Warehouse) w WHERE w.region = $reg",
        ),
        params: BTreeMap::from([(String::from("reg"), json!("east"))]),
        ..AxqlQueryRequest::default()
    };
    let resp = execute_axql_conn(
        &conn,
        &req,
        &schema,
        &catalog,
        None,
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(resp.result.row_count, 1);
    assert!(resp.plan.fanout_protected);
    assert!(resp.plan.compiled_sql.contains("tenant_default"));
    let r0 = resp
        .result
        .rows
        .first()
        .ok_or_else(|| AppError::Config(String::from("missing row")))?;
    assert!(
        r0.get("phone")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .contains('*')
    );
    assert_eq!(
        r0.get("inventory").and_then(serde_json::Value::as_f64),
        Some(500.0)
    );
    assert_eq!(
        r0.get("amount").and_then(serde_json::Value::as_f64),
        Some(300.0)
    );
    Ok(())
}

#[test]
fn axql_match_knowledge_pushdown_and_state_row_policy_filtering() -> Result<(), AppError> {
    let (conn, _w1_id, w2_id) = setup_ax_views_duckdb()?;
    let schema = step27_schema_doc(false);
    let catalog = TenantCatalog::new("default");

    let req = AxqlQueryRequest {
        axql: String::from(
            "SELECT w.node_key, w.inventory FROM OBJECT(Step27Warehouse) w \
             WHERE MATCH_KNOWLEDGE($q, top_k = 5)",
        ),
        params: BTreeMap::from([(String::from("$q"), json!("低库存风险仓库"))]),
        ..AxqlQueryRequest::default()
    };
    let (_, calls) = extract_axql_knowledge_requests(&req)?;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls.first().map(|c| c.top_k), Some(5));

    let empty_resp = execute_axql_conn(
        &conn,
        &req,
        &schema,
        &catalog,
        None,
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(empty_resp.result.row_count, 0);

    let mut recall_map = BTreeMap::new();
    recall_map.insert(0, vec![w2_id]);
    let hit_resp = execute_axql_conn(&conn, &req, &schema, &catalog, None, false, &recall_map)?;
    assert_eq!(hit_resp.plan.knowledge_recall_nodes, 1);
    assert_eq!(hit_resp.result.row_count, 1);
    assert_eq!(
        hit_resp
            .result
            .rows
            .first()
            .and_then(|r| r.get("node_key"))
            .and_then(serde_json::Value::as_str),
        Some("W-27-2")
    );

    let mut pol = PolicyContext::default();
    pol.node_types.insert(
        String::from("Step27Warehouse"),
        NodeTypePolicySpec {
            duckdb_row_filter: Some(String::from(
                "TRY_CAST(json_extract_string(metrics, '$.inventory') AS DOUBLE) < 100",
            )),
            pg_row_filter: None,
            property_masks: BTreeMap::from([(String::from("phone"), MaskRule::Redact)]),
        },
    );
    let governed_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT w.node_key, w.phone, w.inventory FROM OBJECT(Step27Warehouse) w",
        ),
        ..AxqlQueryRequest::default()
    };
    let gov_resp = execute_axql_conn(
        &conn,
        &governed_req,
        &schema,
        &catalog,
        Some(&pol),
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(gov_resp.result.row_count, 1);
    let gr = gov_resp
        .result
        .rows
        .first()
        .ok_or_else(|| AppError::Config(String::from("missing governed row")))?;
    assert_eq!(
        gr.get("node_key").and_then(serde_json::Value::as_str),
        Some("W-27-2")
    );
    assert_eq!(
        gr.get("phone").and_then(serde_json::Value::as_str),
        Some("[REDACTED]")
    );

    let _: AxqlCompilePlan = gov_resp.plan;
    Ok(())
}

#[test]
fn axql_blocks_self_alias_bypass_bad_aliases_and_subqueries() -> Result<(), AppError> {
    let schema = step27_schema_doc(false);
    let catalog = TenantCatalog::new("default");

    for bad_select in [
        "SELECT hallucinated AS hallucinated FROM OBJECT(Step27Warehouse) w",
        "SELECT UPPER(hallucinated) AS hallucinated FROM OBJECT(Step27Warehouse) w",
    ] {
        let req = AxqlQueryRequest {
            axql: String::from(bad_select),
            ..AxqlQueryRequest::default()
        };
        let res = compile_axql_query(&req, &schema, &catalog, None, false, &BTreeMap::new());
        assert!(matches!(res, Err(ref e) if e.error_code() == "AXQL_UNMAPPED_SYMBOL"));
    }

    let valid_group_alias = AxqlQueryRequest {
        axql: String::from(
            "SELECT w.region AS reg_alias, COUNT(w.node_key) AS cnt \
             FROM OBJECT(Step27Warehouse) w GROUP BY reg_alias ORDER BY reg_alias",
        ),
        ..AxqlQueryRequest::default()
    };
    let plan = compile_axql_query(
        &valid_group_alias,
        &schema,
        &catalog,
        None,
        false,
        &BTreeMap::new(),
    )?;
    assert!(plan.plan.compiled_sql.contains("GROUP BY"));

    for bad_alias in [
        "SELECT w.node_key FROM OBJECT(Step27Warehouse) AS \"bad;alias\"",
        "SELECT x.node_key FROM Step27Warehouse AS \"bad;alias\"",
        "SELECT w.node_key FROM MATCH (\"bad;w\":Step27Warehouse)-[:STEP27_FULFILLS]->(o:Step27Order)",
    ] {
        let req = AxqlQueryRequest {
            axql: String::from(bad_alias),
            ..AxqlQueryRequest::default()
        };
        let res = compile_axql_query(&req, &schema, &catalog, None, false, &BTreeMap::new());
        assert!(res.is_err());
    }

    for subq in [
        "SELECT w.node_key FROM OBJECT(Step27Warehouse) w WHERE w.id IN (SELECT id FROM ax.nodes)",
        "SELECT w.node_key FROM OBJECT(Step27Warehouse) w WHERE EXISTS (SELECT 1 FROM ax.nodes)",
        "SELECT (SELECT COUNT(*) FROM ax.nodes) AS c FROM OBJECT(Step27Warehouse) w",
    ] {
        let req = AxqlQueryRequest {
            axql: String::from(subq),
            ..AxqlQueryRequest::default()
        };
        let res = compile_axql_query(&req, &schema, &catalog, None, false, &BTreeMap::new());
        assert!(matches!(res, Err(ref e) if e.error_code() == "JOIN_PATH_UNGROUNDED"));
    }
    Ok(())
}

fn seed_mapped_governance_lake(conn: &Connection, w1_id: Uuid) -> Result<(), AppError> {
    conn.execute_batch(
        "ATTACH ':memory:' AS lake;
         CREATE SCHEMA lake.\"tenant_default\";
         CREATE TABLE lake.\"tenant_default\".\"warehouses\" (
             wh_code VARCHAR, region VARCHAR, phone VARCHAR, inventory DOUBLE
         );
         CREATE TABLE lake.\"tenant_default\".\"orders\" (
             order_id VARCHAR, wh_code VARCHAR, amount DOUBLE
         );
         INSERT INTO lake.\"tenant_default\".\"warehouses\" VALUES
             ('W-27-1', 'east', '13812345678', 500.0),
             ('W-27-2', 'south', '13987654321', 60.0);
         INSERT INTO lake.\"tenant_default\".\"orders\" VALUES
             ('O-27-1', 'W-27-1', 120.0),
             ('O-27-2', 'W-27-1', 180.0);",
    )
    .map_err(|e| AppError::Database(format!("seed lake for mapped governance: {e}")))?;
    conn.execute(
        &format!(
            "UPDATE ax.links SET properties = '{{\"contact_phone\":\"13700009999\"}}' WHERE src_node_id = '{w1_id}'"
        ),
        [],
    )
    .map_err(|e| AppError::Database(format!("update link props: {e}")))?;
    Ok(())
}

#[test]
fn axql_mapped_node_governance_and_edge_metric_masking() -> Result<(), AppError> {
    let (conn, w1_id, _) = setup_ax_views_duckdb()?;
    seed_mapped_governance_lake(&conn, w1_id)?;

    let mut schema = step27_schema_doc(true);
    if let Some(edge) = schema.edge_types.first_mut() {
        edge.properties.push(make_prop(
            "contact_phone",
            DataType::String,
            PropertyKind::Attribute,
            PiiCategory::Phone,
        ));
    }
    let catalog = TenantCatalog::new("default")
        .with_dataset(CatalogDatasetEntry::simple(
            Uuid::new_v4(),
            "warehouses",
            "warehouses",
        ))
        .with_dataset(CatalogDatasetEntry::simple(
            Uuid::new_v4(),
            "orders",
            "orders",
        ));

    let mut pol = PolicyContext::default();
    pol.node_types.insert(
        String::from("Step27Warehouse"),
        NodeTypePolicySpec {
            duckdb_row_filter: Some(String::from("node_key = 'W-27-1'")),
            pg_row_filter: None,
            property_masks: BTreeMap::from([(String::from("inventory"), MaskRule::Redact)]),
        },
    );

    let obj_req = AxqlQueryRequest {
        axql: String::from("SELECT w.node_key, w.inventory FROM OBJECT(Step27Warehouse) w"),
        ..AxqlQueryRequest::default()
    };
    let obj_resp = execute_axql_conn(
        &conn,
        &obj_req,
        &schema,
        &catalog,
        Some(&pol),
        false,
        &BTreeMap::new(),
    )?;
    assert!(obj_resp.plan.compiled_sql.contains("tenant_default"));
    assert_eq!(obj_resp.result.row_count, 1);
    let r0 = obj_resp
        .result
        .rows
        .first()
        .ok_or_else(|| AppError::Config(String::from("missing governed mapped row")))?;
    assert_eq!(
        r0.get("inventory").and_then(serde_json::Value::as_str),
        Some("[REDACTED]")
    );

    let match_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT e.contact_phone FROM MATCH (w:Step27Warehouse)-[e:STEP27_FULFILLS]->(o:Step27Order)",
        ),
        ..AxqlQueryRequest::default()
    };
    let match_resp = execute_axql_conn(
        &conn,
        &match_req,
        &schema,
        &catalog,
        Some(&pol),
        false,
        &BTreeMap::new(),
    )?;
    let ep = match_resp
        .result
        .rows
        .first()
        .and_then(|r| r.get("contact_phone"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    assert!(ep.contains('*'));
    Ok(())
}

fn step42_federated_mappings(live_conn_id: Uuid) -> Vec<MappingSpec> {
    let map_customers = MappingSpec {
        name: String::from("map_live_customers"),
        dataset: String::new(),
        source_mode: MappingSourceMode::FederatedLive,
        live_connection_id: Some(live_conn_id),
        live_object_ref: Some(String::from("public.customers")),
        node_type: String::from("Step42Customer"),
        key_column: String::from("cust_code"),
        title: String::from("{name}"),
        attributes: BTreeMap::from([
            (String::from("dept_id"), String::from("dept_id")),
            (String::from("phone"), String::from("phone")),
        ]),
        links: vec![MappingLinkSpec {
            link_type: String::from("HAS_CREDIT"),
            direction: LinkDirection::Out,
            target_type: String::from("Step42CreditProfile"),
            target_key_column: String::from("cust_code"),
            weight_column: None,
            create_missing_target: false,
        }],
        ..MappingSpec::default()
    };
    let map_orders = MappingSpec {
        name: String::from("map_live_orders"),
        dataset: String::from("live.erp.sales_orders"),
        source_mode: MappingSourceMode::FederatedLive,
        live_connection_id: Some(live_conn_id),
        live_object_ref: Some(String::from("sales_orders")),
        node_type: String::from("Step42SalesOrder"),
        key_column: String::from("order_no"),
        title: String::from("{order_no}"),
        metrics: BTreeMap::from([(String::from("amount"), String::from("amount"))]),
        links: vec![MappingLinkSpec {
            link_type: String::from("PLACED"),
            direction: LinkDirection::In,
            target_type: String::from("Step42Customer"),
            target_key_column: String::from("cust_code"),
            weight_column: None,
            create_missing_target: false,
        }],
        ..MappingSpec::default()
    };
    vec![map_customers, map_orders]
}

fn step42_federated_schema_doc(live_conn_id: Uuid) -> SchemaDoc {
    let customer = NodeTypeSpec {
        name: String::from("Step42Customer"),
        display_name: String::from("联邦客户"),
        semantic_layer_tier: Some(SemanticLayerTier::StaticFact),
        properties: vec![
            make_prop(
                "dept_id",
                DataType::String,
                PropertyKind::Attribute,
                PiiCategory::None,
            ),
            make_prop(
                "phone",
                DataType::String,
                PropertyKind::Attribute,
                PiiCategory::Phone,
            ),
        ],
        ..NodeTypeSpec::default()
    };
    let sales_order = NodeTypeSpec {
        name: String::from("Step42SalesOrder"),
        display_name: String::from("联邦订单"),
        semantic_layer_tier: Some(SemanticLayerTier::EventDynamic),
        properties: vec![make_prop(
            "amount",
            DataType::Float64,
            PropertyKind::Metric,
            PiiCategory::None,
        )],
        ..NodeTypeSpec::default()
    };
    let credit_profile = NodeTypeSpec {
        name: String::from("Step42CreditProfile"),
        display_name: String::from("图谱授信档案"),
        semantic_layer_tier: Some(SemanticLayerTier::StaticFact),
        properties: vec![make_prop(
            "rating",
            DataType::String,
            PropertyKind::Attribute,
            PiiCategory::None,
        )],
        ..NodeTypeSpec::default()
    };
    let placed = EdgeTypeSpec {
        name: String::from("PLACED"),
        src_type_name: String::from("Step42Customer"),
        dst_type_name: String::from("Step42SalesOrder"),
        cardinality: Cardinality::OneToMany,
        ..EdgeTypeSpec::default()
    };
    let has_credit = EdgeTypeSpec {
        name: String::from("HAS_CREDIT"),
        src_type_name: String::from("Step42Customer"),
        dst_type_name: String::from("Step42CreditProfile"),
        cardinality: Cardinality::OneToOne,
        ..EdgeTypeSpec::default()
    };
    SchemaDoc {
        node_types: vec![customer, sales_order, credit_profile],
        edge_types: vec![placed, has_credit],
        mappings: step42_federated_mappings(live_conn_id),
    }
}

fn step42_federated_schema_and_duckdb() -> Result<(Connection, SchemaDoc, TenantCatalog), AppError>
{
    let conn = Connection::open_in_memory()
        .map_err(|e| AppError::Database(format!("open_in_memory: {e}")))?;
    register_mask_udfs(&conn, "default", None)?;
    let cp1_id = Uuid::new_v4();
    let cp2_id = Uuid::new_v4();

    conn.execute_batch(&format!(
        "ATTACH ':memory:' AS live_erp;
         CREATE SCHEMA live_erp.public;
         CREATE TABLE live_erp.public.customers (
             cust_code VARCHAR, name VARCHAR, dept_id VARCHAR, phone VARCHAR
         );
         CREATE TABLE live_erp.public.sales_orders (
             order_no VARCHAR, cust_code VARCHAR, amount DOUBLE
         );
         INSERT INTO live_erp.public.customers VALUES
             ('C-100', '华东精密客户', 'EAST', '13812345678'),
             ('C-200', '西部重工客户', 'WEST', '13999998888');
         INSERT INTO live_erp.public.sales_orders VALUES
             ('SO-1', 'C-100', 250.0),
             ('SO-2', 'C-100', 150.0),
             ('SO-3', 'C-200', 900.0);
         CREATE SCHEMA ax;
         CREATE TABLE ax.nodes (
             id VARCHAR, type_name VARCHAR, node_key VARCHAR, title VARCHAR,
             properties VARCHAR, metrics VARCHAR, geo_lng DOUBLE, geo_lat DOUBLE, updated_at TIMESTAMPTZ
         );
         CREATE TABLE ax.links (
             id VARCHAR, link_type VARCHAR, src_node_id VARCHAR, dst_node_id VARCHAR,
             weight DOUBLE, properties VARCHAR, metrics VARCHAR, updated_at TIMESTAMPTZ
         );
         INSERT INTO ax.nodes VALUES
             ('{cp1_id}', 'Step42CreditProfile', 'C-100', 'AAA授信档案', '{{\"cust_code\":\"C-100\",\"rating\":\"AAA\"}}', '{{}}', NULL, NULL, CURRENT_TIMESTAMP),
             ('{cp2_id}', 'Step42CreditProfile', 'C-200', 'BBB授信档案', '{{\"cust_code\":\"C-200\",\"rating\":\"BBB\"}}', '{{}}', NULL, NULL, CURRENT_TIMESTAMP);"
    ))
    .map_err(|e| AppError::Database(format!("seed step42 live + ax: {e}")))?;

    let live_conn_id = Uuid::new_v4();
    let schema = step42_federated_schema_doc(live_conn_id);

    let mut catalog = TenantCatalog::new("default").with_live_permission(true);
    catalog.register_live_connection_meta(live_conn_id, "erp", "public");
    catalog.insert_live_table(CatalogLiveTable {
        connection_id: Some(live_conn_id),
        connection_name: String::from("erp"),
        schema_name: String::from("public"),
        table_name: String::from("customers"),
        columns: BTreeMap::new(),
    });
    catalog.insert_live_table(CatalogLiveTable {
        connection_id: Some(live_conn_id),
        connection_name: String::from("erp"),
        schema_name: String::from("public"),
        table_name: String::from("sales_orders"),
        columns: BTreeMap::new(),
    });

    Ok((conn, schema, catalog))
}

fn make_step42_customer_policy() -> PolicyContext {
    let mut pol = PolicyContext::default();
    pol.node_types.insert(
        String::from("Step42Customer"),
        NodeTypePolicySpec {
            duckdb_row_filter: Some(String::from(
                "json_extract_string(properties, '$.dept_id') = 'EAST'",
            )),
            pg_row_filter: None,
            property_masks: BTreeMap::from([(String::from("phone"), MaskRule::MaskPhone)]),
        },
    );
    pol
}

#[test]
fn step42_federated_live_zero_copy_join_and_inner_cte_anti_inference() -> Result<(), AppError> {
    let (conn, schema, catalog) = step42_federated_schema_and_duckdb()?;

    let no_live_catalog = catalog.clone().with_live_permission(false);
    let obj_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT c.node_key, c.phone, c.amount FROM OBJECT(Step42Customer) c ORDER BY c.node_key",
        ),
        ..AxqlQueryRequest::default()
    };
    let denied = compile_axql_query(
        &obj_req,
        &schema,
        &no_live_catalog,
        None,
        false,
        &BTreeMap::new(),
    );
    assert!(matches!(
        denied,
        Err(AppError::Forbidden("PERMISSION_DENIED"))
    ));

    let pol = make_step42_customer_policy();

    let resp = execute_axql_conn(
        &conn,
        &obj_req,
        &schema,
        &catalog,
        Some(&pol),
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(
        resp.plan.federated_live_sources,
        vec![
            String::from("live.erp.customers"),
            String::from("live.erp.sales_orders")
        ]
    );
    assert_eq!(resp.result.row_count, 1);
    let r0 = resp
        .result
        .rows
        .first()
        .ok_or_else(|| AppError::Config(String::from("missing federated customer row")))?;
    assert_eq!(
        r0.get("node_key").and_then(serde_json::Value::as_str),
        Some("C-100")
    );
    assert_eq!(
        r0.get("phone").and_then(serde_json::Value::as_str),
        Some("138****5678")
    );
    assert_eq!(
        r0.get("amount").and_then(serde_json::Value::as_f64),
        Some(400.0)
    );

    // Anti-inference: outer WHERE against raw PII digits sees only masked strings -> 0 rows.
    let probe_raw_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT c.node_key, c.phone FROM OBJECT(Step42Customer) c WHERE c.phone LIKE '1381234%'",
        ),
        ..AxqlQueryRequest::default()
    };
    let probe_raw_resp = execute_axql_conn(
        &conn,
        &probe_raw_req,
        &schema,
        &catalog,
        Some(&pol),
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(probe_raw_resp.result.row_count, 0);

    let probe_masked_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT c.node_key, c.phone FROM OBJECT(Step42Customer) c WHERE c.phone LIKE '138****%'",
        ),
        ..AxqlQueryRequest::default()
    };
    let probe_masked_resp = execute_axql_conn(
        &conn,
        &probe_masked_req,
        &schema,
        &catalog,
        Some(&pol),
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(probe_masked_resp.result.row_count, 1);

    Ok(())
}

fn step42_equipment_view_catalog() -> TenantCatalog {
    TenantCatalog::new("default")
        .with_dataset(CatalogDatasetEntry::simple(
            Uuid::new_v4(),
            "equipment",
            "equipment",
        ))
        .with_registered_view(RegisteredViewSpec {
            slug: String::from("expiring_equipment"),
            sql_template: String::from(
                "SELECT equip_id, dept_id, days_left, health_score \
                 FROM equipment \
                 WHERE days_left <= :cutoff_days AND health_score >= :min_score",
            ),
            params_schema: vec![
                QueryParamSpec {
                    name: String::from("cutoff_days"),
                    data_type: DataType::Int64,
                    default: None,
                },
                QueryParamSpec {
                    name: String::from("min_score"),
                    data_type: DataType::Float64,
                    default: Some(json!(60.0)),
                },
            ],
            enabled: true,
        })
        .with_registered_view(RegisteredViewSpec {
            slug: String::from("disabled_equipment"),
            sql_template: String::from("SELECT equip_id FROM equipment"),
            params_schema: Vec::new(),
            enabled: false,
        })
}

#[test]
fn step42_parameterized_from_view_and_outer_predicate_pushdown() -> Result<(), AppError> {
    let conn = Connection::open_in_memory()
        .map_err(|e| AppError::Database(format!("open_in_memory: {e}")))?;
    register_mask_udfs(&conn, "default", None)?;
    conn.execute_batch(
        "ATTACH ':memory:' AS lake;
         CREATE SCHEMA lake.\"tenant_default\";
         CREATE TABLE lake.\"tenant_default\".\"equipment\" (
             equip_id VARCHAR, dept_id VARCHAR, days_left BIGINT, health_score DOUBLE
         );
         INSERT INTO lake.\"tenant_default\".\"equipment\" VALUES
             ('EQ-01', 'EAST_PLANT', 10, 82.0),
             ('EQ-02', 'EAST_PLANT', 45, 95.0),
             ('EQ-03', 'WEST_PLANT', 12, 75.0),
             ('EQ-04', 'EAST_PLANT', 20, 50.0);",
    )
    .map_err(|e| AppError::Database(format!("seed equipment lake: {e}")))?;

    let catalog = step42_equipment_view_catalog();

    let schema = SchemaDoc::default();
    let req = AxqlQueryRequest {
        axql: String::from(
            "SELECT v.equip_id, v.days_left FROM VIEW(expiring_equipment, cutoff_days = $cutoff) AS v \
             WHERE v.dept_id = 'EAST_PLANT' ORDER BY v.days_left ASC",
        ),
        params: BTreeMap::from([(String::from("cutoff"), json!(30))]),
        ..AxqlQueryRequest::default()
    };
    let resp = execute_axql_conn(
        &conn,
        &req,
        &schema,
        &catalog,
        None,
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(
        resp.plan.referenced_views,
        vec![String::from("expiring_equipment")]
    );
    assert_eq!(
        resp.plan.referenced_datasets,
        vec![String::from("equipment")]
    );
    assert!(resp.plan.compiled_sql.contains("__view_v"));
    assert_eq!(resp.result.row_count, 1);
    assert_eq!(
        resp.result
            .rows
            .first()
            .and_then(|r| r.get("equip_id"))
            .and_then(serde_json::Value::as_str),
        Some("EQ-01")
    );

    for bad_view_q in [
        "SELECT v.equip_id FROM VIEW(disabled_equipment) AS v",
        "SELECT v.equip_id FROM VIEW(non_existent_view) AS v",
    ] {
        let bad_req = AxqlQueryRequest {
            axql: String::from(bad_view_q),
            ..AxqlQueryRequest::default()
        };
        let err = compile_axql_query(&bad_req, &schema, &catalog, None, false, &BTreeMap::new());
        assert!(matches!(err, Err(ref e) if e.error_code() == "AXQL_UNMAPPED_SYMBOL"));
    }

    Ok(())
}

#[test]
fn step42_multi_branch_from_match_and_select_graph_payload() -> Result<(), AppError> {
    let (conn, schema, catalog) = step42_federated_schema_and_duckdb()?;

    let disconnected_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT c1.node_key FROM MATCH (c1:Step42Customer)-[:PLACED]->(o:Step42SalesOrder), \
             (c2:Step42Customer)-[:HAS_CREDIT]->(r:Step42CreditProfile)",
        ),
        ..AxqlQueryRequest::default()
    };
    let disc_err = compile_axql_query(
        &disconnected_req,
        &schema,
        &catalog,
        None,
        false,
        &BTreeMap::new(),
    );
    assert!(matches!(disc_err, Err(ref e) if e.error_code() == "JOIN_PATH_UNGROUNDED"));

    let branch_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT c.node_key, o.id AS order_no, o.amount, r.rating \
             FROM MATCH (c:Step42Customer)-[:PLACED]->(o:Step42SalesOrder), \
                        (c)-[:HAS_CREDIT]->(r:Step42CreditProfile) \
             WHERE c.node_key = 'C-100' ORDER BY o.amount DESC",
        ),
        ..AxqlQueryRequest::default()
    };
    let branch_resp = execute_axql_conn(
        &conn,
        &branch_req,
        &schema,
        &catalog,
        None,
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(branch_resp.result.row_count, 2);
    assert_eq!(
        branch_resp
            .result
            .rows
            .first()
            .and_then(|r| r.get("rating"))
            .and_then(serde_json::Value::as_str),
        Some("AAA")
    );

    let graph_req = AxqlQueryRequest {
        axql: String::from(
            "SELECT GRAPH FROM MATCH (c:Step42Customer)-[:PLACED]->(o:Step42SalesOrder), \
                                     (c)-[:HAS_CREDIT]->(r:Step42CreditProfile) \
             WHERE c.node_key = 'C-100'",
        ),
        ..AxqlQueryRequest::default()
    };
    let graph_resp = execute_axql_conn(
        &conn,
        &graph_req,
        &schema,
        &catalog,
        None,
        false,
        &BTreeMap::new(),
    )?;
    assert!(graph_resp.plan.returns_graph);
    let payload = graph_resp
        .graph
        .ok_or_else(|| AppError::Config(String::from("expected Some(AxqlGraphPayload)")))?;
    assert_eq!(payload.nodes.len(), 4);
    assert_eq!(payload.links.len(), 3);
    assert!(
        payload
            .nodes
            .iter()
            .any(|n| n.alias == "c" && n.node_key == "C-100")
    );
    assert!(
        payload
            .nodes
            .iter()
            .any(|n| n.alias == "r" && n.node_key == "C-100")
    );

    Ok(())
}

fn setup_step42_edge_guard_duckdb() -> Result<(Connection, SchemaDoc, TenantCatalog), AppError> {
    let conn = Connection::open_in_memory()
        .map_err(|e| AppError::Database(format!("open_in_memory: {e}")))?;
    register_mask_udfs(&conn, "default", None)?;
    let (s1, d1, d2, d3) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (e_ok, e_overload, e_expired) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let expired_ts = (Utc::now() - chrono::Duration::hours(48)).to_rfc3339();
    conn.execute_batch(&format!(
        "CREATE SCHEMA ax;
         CREATE TABLE ax.nodes (
             id VARCHAR, type_name VARCHAR, node_key VARCHAR, title VARCHAR,
             properties VARCHAR, metrics VARCHAR, geo_lng DOUBLE, geo_lat DOUBLE, updated_at TIMESTAMPTZ
         );
         CREATE TABLE ax.links (
             id VARCHAR, link_type VARCHAR, src_node_id VARCHAR, dst_node_id VARCHAR,
             weight DOUBLE, properties VARCHAR, metrics VARCHAR, updated_at TIMESTAMPTZ
         );
         INSERT INTO ax.nodes VALUES
             ('{s1}', 'Hub', 'H-1', '主枢纽', '{{}}', '{{}}', NULL, NULL, CURRENT_TIMESTAMP),
             ('{d1}', 'Station', 'S-OK', '正常站点', '{{}}', '{{}}', NULL, NULL, CURRENT_TIMESTAMP),
             ('{d2}', 'Station', 'S-HOT', '过载站点', '{{}}', '{{}}', NULL, NULL, CURRENT_TIMESTAMP),
             ('{d3}', 'Station', 'S-OLD', '过期站点', '{{}}', '{{}}', NULL, NULL, CURRENT_TIMESTAMP);
         INSERT INTO ax.links VALUES
             ('{e_ok}', 'DISPATCH_LINE', '{s1}', '{d1}', 1.0, '{{\"audit_phone\":\"13911110001\"}}', '{{\"flow_load\":0.45}}', CURRENT_TIMESTAMP),
             ('{e_overload}', 'DISPATCH_LINE', '{s1}', '{d2}', 1.0, '{{\"audit_phone\":\"13911110002\"}}', '{{\"flow_load\":0.95}}', CURRENT_TIMESTAMP),
             ('{e_expired}', 'DISPATCH_LINE', '{s1}', '{d3}', 1.0, '{{\"audit_phone\":\"13911110003\"}}', '{{\"flow_load\":0.20}}', CAST('{expired_ts}' AS TIMESTAMPTZ));"
    ))
    .map_err(|e| AppError::Database(format!("seed edge state graph: {e}")))?;

    let edge_spec = EdgeTypeSpec {
        name: String::from("DISPATCH_LINE"),
        src_type_name: String::from("Hub"),
        dst_type_name: String::from("Station"),
        cardinality: Cardinality::OneToMany,
        properties: vec![
            make_prop(
                "audit_phone",
                DataType::String,
                PropertyKind::Attribute,
                PiiCategory::Phone,
            ),
            make_prop(
                "flow_load",
                DataType::Float64,
                PropertyKind::Metric,
                PiiCategory::None,
            ),
        ],
        ..EdgeTypeSpec::default()
    };
    let schema = SchemaDoc {
        node_types: vec![
            NodeTypeSpec {
                name: String::from("Hub"),
                display_name: String::from("枢纽"),
                ..NodeTypeSpec::default()
            },
            NodeTypeSpec {
                name: String::from("Station"),
                display_name: String::from("站点"),
                ..NodeTypeSpec::default()
            },
        ],
        edge_types: vec![edge_spec],
        mappings: Vec::new(),
    };
    Ok((conn, schema, TenantCatalog::new("default")))
}

fn make_step42_edge_policies() -> (
    Vec<RowPolicyRecord>,
    Vec<ColumnPolicyRecord>,
    Vec<(String, PiiCategory)>,
) {
    let row_policies = vec![RowPolicyRecord {
        id: Uuid::new_v4(),
        tenant_id: String::from("default"),
        name: String::from("healthy_fresh_dispatch_edges"),
        target_kind: PolicyTargetKind::EdgeType,
        target_ref: String::from("DISPATCH_LINE"),
        applies_to: SubjectSelector::default(),
        predicate: String::from("metrics.flow_load <= 0.85"),
        enabled: true,
        policy_mode: RowPolicyMode::StateDriven,
        ttl_timestamp_field: Some(String::from("edge.updated_at")),
        ttl_max_age_hours: Some(24),
        created_at: Utc::now(),
    }];
    let col_policies = vec![ColumnPolicyRecord {
        id: Uuid::new_v4(),
        tenant_id: String::from("default"),
        target_kind: PolicyTargetKind::EdgeType,
        target_ref: String::from("DISPATCH_LINE"),
        column_name: String::from("audit_phone"),
        mask_rule: MaskRule::MaskPhone,
        exempt: SubjectSelector {
            roles: vec![String::from("RISK_AUDITOR")],
            depts: Vec::new(),
            users: Vec::new(),
        },
    }];
    let edge_props = vec![
        (String::from("audit_phone"), PiiCategory::Phone),
        (String::from("flow_load"), PiiCategory::None),
    ];
    (row_policies, col_policies, edge_props)
}

fn make_step42_edge_principal(role: &str) -> GuardPrincipalProfile {
    GuardPrincipalProfile {
        user_id: Uuid::new_v4(),
        tenant_id: String::from("default"),
        username: String::from("viewer"),
        display_name: String::from("Viewer"),
        email: String::new(),
        dept_id: String::from("ops"),
        clearance: Sensitivity::Internal,
        status: UserAccountStatus::Active,
        tokens_valid_after: chrono::DateTime::UNIX_EPOCH,
        roles: vec![String::from(role)],
        permissions: BTreeSet::from([Permission::DataRead]),
        attributes: BTreeMap::new(),
    }
}

#[test]
fn step42_edge_type_state_driven_row_pruning_and_property_mask_exemption() -> Result<(), AppError> {
    let (conn, schema, catalog) = setup_step42_edge_guard_duckdb()?;
    let (row_policies, col_policies, edge_props) = make_step42_edge_policies();
    let dept_lineage = vec![String::from("ops")];

    let viewer_profile = make_step42_edge_principal("VIEWER");
    let (viewer_edge_pol, viewer_exempt) = resolve_edge_type_policy(&EdgeTypePolicyInput {
        profile: &viewer_profile,
        dept_lineage: &dept_lineage,
        edge_type_name: "DISPATCH_LINE",
        properties: &edge_props,
        row_policies: &row_policies,
        default_deny: true,
        column_policies: &col_policies,
        active_grants: &[],
        reveal_pii: false,
    })?;
    assert!(!viewer_exempt);
    let mut viewer_ctx = PolicyContext::default();
    insert_edge_policy(&mut viewer_ctx, "DISPATCH_LINE", viewer_edge_pol);

    let req = AxqlQueryRequest {
        axql: String::from(
            "SELECT s.node_key, e.audit_phone \
             FROM MATCH (h:Hub)-[e:DISPATCH_LINE]->(s:Station) ORDER BY s.node_key",
        ),
        ..AxqlQueryRequest::default()
    };
    let viewer_resp = execute_axql_conn(
        &conn,
        &req,
        &schema,
        &catalog,
        Some(&viewer_ctx),
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(viewer_resp.result.row_count, 1);
    let vr0 = viewer_resp
        .result
        .rows
        .first()
        .ok_or_else(|| AppError::Config(String::from("missing viewer edge row")))?;
    assert_eq!(
        vr0.get("node_key").and_then(serde_json::Value::as_str),
        Some("S-OK")
    );
    assert_eq!(
        vr0.get("audit_phone").and_then(serde_json::Value::as_str),
        Some("139****0001")
    );

    let auditor_profile = GuardPrincipalProfile {
        roles: vec![String::from("RISK_AUDITOR")],
        ..viewer_profile
    };
    let (auditor_edge_pol, auditor_exempt) = resolve_edge_type_policy(&EdgeTypePolicyInput {
        profile: &auditor_profile,
        dept_lineage: &dept_lineage,
        edge_type_name: "DISPATCH_LINE",
        properties: &edge_props,
        row_policies: &row_policies,
        default_deny: true,
        column_policies: &col_policies,
        active_grants: &[],
        reveal_pii: true,
    })?;
    assert!(auditor_exempt);
    let mut auditor_ctx = PolicyContext {
        reveal_pii_authorized: true,
        ..PolicyContext::default()
    };
    insert_edge_policy(&mut auditor_ctx, "DISPATCH_LINE", auditor_edge_pol);

    let auditor_req = AxqlQueryRequest {
        reveal_pii: true,
        ..req
    };
    let auditor_resp = execute_axql_conn(
        &conn,
        &auditor_req,
        &schema,
        &catalog,
        Some(&auditor_ctx),
        false,
        &BTreeMap::new(),
    )?;
    assert_eq!(auditor_resp.result.row_count, 1);
    assert_eq!(
        auditor_resp
            .result
            .rows
            .first()
            .and_then(|r| r.get("audit_phone"))
            .and_then(serde_json::Value::as_str),
        Some("13911110001")
    );
    Ok(())
}
