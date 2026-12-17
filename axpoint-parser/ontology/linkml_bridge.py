from __future__ import annotations

import json
import re
from typing import Any

import orjson
import rdflib
import yaml  # type: ignore[import-untyped]
from linkml.generators.jsonschemagen import JsonSchemaGenerator
from linkml.generators.owlgen import OwlSchemaGenerator
from linkml.generators.shaclgen import ShaclGenerator
from linkml_runtime.dumpers import yaml_dumper
from linkml_runtime.linkml_model.meta import (
    Annotation,
    ClassDefinition,
    EnumDefinition,
    PermissibleValue,
    SchemaDefinition,
    SlotDefinition,
)
from linkml_runtime.utils.schemaview import SchemaView
from rdflib import OWL, RDF, RDFS, SH, XSD

from schemas import (
    OntologyExportFormatLiteral,
    OntologyExportRequest,
    OntologyExportResponse,
    OntologyImportRequest,
    OntologyImportResponse,
)
from security import SidecarError

_PROP_IDENT_RE = re.compile(r"[^a-z0-9_]+")
_CLASS_IDENT_RE = re.compile(r"[^A-Za-z0-9]+")

_AX_TO_LINKML_RANGE: dict[str, str] = {
    "STRING": "string",
    "INT64": "integer",
    "FLOAT64": "float",
    "DECIMAL": "decimal",
    "BOOLEAN": "boolean",
    "DATE": "date",
    "TIMESTAMP": "datetime",
    "BINARY": "string",
    "JSON": "string",
    "LIST": "string",
    "STRUCT": "string",
}

_LINKML_TO_AX_TYPE: dict[str, str] = {
    "string": "STRING",
    "integer": "INT64",
    "int": "INT64",
    "float": "FLOAT64",
    "double": "FLOAT64",
    "decimal": "DECIMAL",
    "boolean": "BOOLEAN",
    "date": "DATE",
    "datetime": "TIMESTAMP",
    "time": "STRING",
    "uri": "STRING",
    "uriorcurie": "STRING",
    "ncname": "STRING",
}

_XSD_TO_AX_TYPE: dict[str, str] = {
    str(XSD.string): "STRING",
    str(XSD.integer): "INT64",
    str(XSD.int): "INT64",
    str(XSD.long): "INT64",
    str(XSD.float): "FLOAT64",
    str(XSD.double): "FLOAT64",
    str(XSD.decimal): "DECIMAL",
    str(XSD.boolean): "BOOLEAN",
    str(XSD.date): "DATE",
    str(XSD.dateTime): "TIMESTAMP",
}

_FORMAT_CONTENT_TYPES: dict[OntologyExportFormatLiteral, str] = {
    "LINKML_YAML": "application/yaml",
    "OWL_TURTLE": "text/turtle",
    "JSON_SCHEMA": "application/schema+json",
    "SHACL": "text/turtle",
}


def _normalize_prop_name(raw: str) -> str:
    cleaned = _PROP_IDENT_RE.sub("_", raw.strip().lower()).strip("_")
    if not cleaned:
        return "attr"
    if not cleaned[0].isalpha():
        cleaned = f"p_{cleaned}"
    return cleaned[:63]


def _normalize_class_name(raw: str) -> str:
    parts = [p for p in _CLASS_IDENT_RE.split(raw.strip()) if p]
    if not parts:
        return "Entity"
    joined = "".join(p[:1].upper() + p[1:] for p in parts)
    if not joined[0].isalpha():
        joined = f"N{joined}"
    return joined[:63]


def _normalize_edge_name(raw: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9_]+", "_", raw.strip()).strip("_").upper()
    return cleaned[:63] if cleaned else "RELATES_TO"


def _local_name(uri_or_str: Any) -> str:
    text = str(uri_or_str)
    if "#" in text:
        text = text.rsplit("#", 1)[-1]
    if "/" in text:
        text = text.rstrip("/").rsplit("/", 1)[-1]
    if ":" in text:
        text = text.rsplit(":", 1)[-1]
    return text


def _build_linkml_schema(req: OntologyExportRequest) -> tuple[SchemaDefinition, int, int]:
    slug = re.sub(r"[^a-zA-Z0-9_-]+", "_", req.subgraph_slug.strip() or "main") or "main"
    schema_uri = f"https://axpoint.xbluenode.local/ontology/{slug}"

    node_types = req.schema_doc.get("node_types") or []
    edge_types = req.schema_doc.get("edge_types") or []
    if not isinstance(node_types, list) or not isinstance(edge_types, list):
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            "schema_doc.node_types and edge_types must be lists",
        )

    classes: dict[str, ClassDefinition] = {}
    slots: dict[str, SlotDefinition] = {}
    enums: dict[str, EnumDefinition] = {}
    slot_domains: dict[str, set[str]] = {}
    class_slot_names: dict[str, list[str]] = {}

    for nt in node_types:
        if not isinstance(nt, dict):
            continue
        cls_name = str(nt.get("name") or "").strip()
        if not cls_name:
            continue
        class_slot_names[cls_name] = []
        slot_usage: dict[str, SlotDefinition] = {}

        for prop in nt.get("properties") or []:
            if not isinstance(prop, dict):
                continue
            p_name = str(prop.get("name") or "").strip()
            if not p_name:
                continue
            data_type = str(prop.get("data_type") or "STRING").upper()
            prop_kind = str(prop.get("kind") or "ATTRIBUTE").upper()
            unit = prop.get("unit")
            required = bool(prop.get("required", False))
            p_desc = str(prop.get("description") or prop.get("display_name") or "").strip()
            allowed_vals = prop.get("allowed_values")

            range_name = _AX_TO_LINKML_RANGE.get(data_type, "string")
            if isinstance(allowed_vals, list) and allowed_vals:
                enum_name = f"{cls_name}_{_normalize_class_name(p_name)}Enum"
                enums[enum_name] = EnumDefinition(
                    name=enum_name,
                    permissible_values={
                        str(v): PermissibleValue(text=str(v))
                        for v in allowed_vals
                        if str(v).strip()
                    },
                )
                range_name = enum_name

            annots: dict[str, Annotation] = {
                "ax_property_kind": Annotation(tag="ax_property_kind", value=prop_kind),
                "ax_data_type": Annotation(tag="ax_data_type", value=data_type),
            }
            if unit:
                annots["ax_unit"] = Annotation(tag="ax_unit", value=str(unit))
            if prop.get("display_name"):
                annots["ax_display_name"] = Annotation(
                    tag="ax_display_name", value=str(prop["display_name"])
                )

            class_slot_names[cls_name].append(p_name)
            slot_domains.setdefault(p_name, set()).add(cls_name)

            if p_name not in slots:
                slots[p_name] = SlotDefinition(
                    name=p_name,
                    range=range_name,
                    description=p_desc or None,
                    required=required,
                    annotations=annots,
                )
            else:
                # Preserve class-specific overrides via slot_usage
                slot_usage[p_name] = SlotDefinition(
                    name=p_name,
                    range=range_name,
                    description=p_desc or None,
                    required=required,
                    annotations=annots,
                )

        cls_annots: dict[str, Annotation] = {}
        if nt.get("display_name"):
            cls_annots["ax_display_name"] = Annotation(
                tag="ax_display_name", value=str(nt["display_name"])
            )
        if nt.get("domain_group"):
            cls_annots["ax_domain_group"] = Annotation(
                tag="ax_domain_group", value=str(nt["domain_group"])
            )
        classes[cls_name] = ClassDefinition(
            name=cls_name,
            description=str(nt.get("description") or nt.get("display_name") or "").strip() or None,
            slots=list(dict.fromkeys(class_slot_names[cls_name])),
            slot_usage=slot_usage,
            annotations=cls_annots,
        )

    relation_count = 0
    for et in edge_types:
        if not isinstance(et, dict):
            continue
        edge_name = str(et.get("name") or "").strip()
        src_type = str(et.get("src_type_name") or "").strip()
        dst_type = str(et.get("dst_type_name") or "").strip()
        if not edge_name or not src_type or not dst_type:
            continue
        relation_count += 1

        # Ensure src/dst classes exist even if edge references an undeclared class
        for endpoint in (src_type, dst_type):
            if endpoint not in classes:
                classes[endpoint] = ClassDefinition(name=endpoint, slots=[])

        card = str(et.get("cardinality") or "MANY_TO_MANY").upper()
        multivalued = card in {"MANY_TO_MANY", "ONE_TO_MANY", "N:M", "1:N"}
        impact_weight = float(et.get("impact_weight") or 0.6)

        slot_key = edge_name.lower()
        if slot_key in slots:
            slot_key = f"rel_{src_type.lower()}_{edge_name.lower()}"

        edge_annots: dict[str, Annotation] = {
            "ax_edge_name": Annotation(tag="ax_edge_name", value=edge_name),
            "ax_cardinality": Annotation(tag="ax_cardinality", value=card),
            "ax_impact_weight": Annotation(tag="ax_impact_weight", value=str(impact_weight)),
            "ax_src_type_name": Annotation(tag="ax_src_type_name", value=src_type),
            "ax_dst_type_name": Annotation(tag="ax_dst_type_name", value=dst_type),
        }
        slots[slot_key] = SlotDefinition(
            name=slot_key,
            domain=src_type,
            range=dst_type,
            multivalued=multivalued,
            description=str(et.get("description") or "").strip() or None,
            annotations=edge_annots,
        )
        src_cls = classes[src_type]
        if slot_key not in src_cls.slots:
            src_cls.slots.append(slot_key)

    # Assign single-domain slots so OWL/SHACL generators emit clean property domains
    for s_name, doms in slot_domains.items():
        if len(doms) == 1 and s_name in slots and slots[s_name].domain is None:
            slots[s_name].domain = next(iter(doms))

    schema = SchemaDefinition(
        id=schema_uri,
        name=slug,
        title=f"AxPoint Ontology ({slug})",
        prefixes={
            "linkml": "https://w3id.org/linkml/",
            "ax": f"{schema_uri}/",
        },
        default_prefix="ax",
        imports=["linkml:types"],
        classes=classes,
        slots=slots,
        enums=enums,
    )
    return schema, len(classes), relation_count


def export_ontology(req: OntologyExportRequest) -> OntologyExportResponse:
    """Export SchemaDoc deterministically to LINKML_YAML, OWL_TURTLE, JSON_SCHEMA, or SHACL."""
    schema, class_count, relation_count = _build_linkml_schema(req)
    yaml_str = str(yaml_dumper.dumps(schema))

    if req.format == "LINKML_YAML":
        content = yaml_str
    elif req.format == "OWL_TURTLE":
        content = OwlSchemaGenerator(
            yaml_str,
            format="ttl",
            skip_vacuous_min_zero_cardinality_axioms=True,
            skip_vacuous_local_range_axioms=True,
            consolidate_cardinality_axioms=True,
        ).serialize()
    elif req.format == "JSON_SCHEMA":
        content = JsonSchemaGenerator(yaml_str).serialize()
    elif req.format == "SHACL":
        content = ShaclGenerator(yaml_str).serialize()
    else:
        raise SidecarError(400, "INVALID_ARGUMENT", f"unsupported ontology format: {req.format!r}")

    return OntologyExportResponse(
        format=req.format,
        content_type=_FORMAT_CONTENT_TYPES[req.format],
        content=content,
        class_count=class_count,
        relation_count=relation_count,
    )


def _make_proposed_property(
    *,
    name: str,
    data_type: str = "STRING",
    display_name: str = "",
    description: str = "",
    unit: str | None = None,
    kind: str = "ATTRIBUTE",
    required: bool = False,
    allowed_values: list[str] | None = None,
) -> dict[str, Any]:
    prop_name = _normalize_prop_name(name)
    out: dict[str, Any] = {
        "name": prop_name,
        "display_name": display_name or prop_name,
        "description": description,
        "data_type": data_type,
        "kind": kind if kind in {"ATTRIBUTE", "METRIC"} else "ATTRIBUTE",
        "required": required,
        "pii_category": "NONE",
        "maturity": "PROPOSED",
    }
    if unit:
        out["unit"] = unit
    if allowed_values:
        out["allowed_values"] = allowed_values
    return out


def _make_proposed_node(
    *,
    name: str,
    display_name: str = "",
    description: str = "",
    properties: list[dict[str, Any]] | None = None,
    domain_group: str | None = None,
) -> dict[str, Any]:
    cls_name = _normalize_class_name(name)
    out: dict[str, Any] = {
        "name": cls_name,
        "display_name": display_name or cls_name,
        "description": description,
        "properties": properties or [],
        "agg_rules": [],
        "derived_rules": [],
        "maturity": "PROPOSED",
    }
    if domain_group:
        out["domain_group"] = domain_group
    return out


def _make_proposed_edge(
    *,
    name: str,
    src_type_name: str,
    dst_type_name: str,
    description: str = "",
    cardinality: str = "MANY_TO_MANY",
    impact_weight: float = 0.6,
) -> dict[str, Any]:
    return {
        "name": _normalize_edge_name(name),
        "src_type_name": _normalize_class_name(src_type_name),
        "dst_type_name": _normalize_class_name(dst_type_name),
        "impact_weight": max(0.01, min(1.0, float(impact_weight))),
        "cardinality": cardinality,
        "description": description,
        "properties": [],
        "maturity": "PROPOSED",
    }


def _import_linkml_yaml(content: str) -> tuple[dict[str, Any], list[str]]:
    warnings: list[str] = []
    try:
        raw_obj = yaml.safe_load(content)
    except yaml.YAMLError as exc:
        raise SidecarError(422, "PARSE_MALFORMED", f"invalid LinkML YAML: {exc}") from exc

    if not isinstance(raw_obj, dict):
        raise SidecarError(422, "PARSE_MALFORMED", "LinkML YAML root must be a mapping")

    try:
        sv = SchemaView(content)
    except Exception as exc:
        raise SidecarError(422, "PARSE_MALFORMED", f"invalid LinkML schema: {exc}") from exc

    unmapped: list[str] = []
    if raw_obj.get("rules"):
        unmapped.append("rules")
    if raw_obj.get("subsets"):
        unmapped.append("subsets")

    all_classes = sv.all_classes(imports=False)
    all_enums = sv.all_enums(imports=False)
    node_types: list[dict[str, Any]] = []
    edge_types: list[dict[str, Any]] = []
    seen_edges: set[tuple[str, str, str]] = set()

    for cls_name, cls_def in all_classes.items():
        if cls_def.abstract:
            unmapped.append(f"abstract_class:{cls_name}")
        if cls_def.mixins:
            unmapped.append(f"mixins:{cls_name}")

        cls_annots = cls_def.annotations or {}
        disp = (
            str(cls_annots["ax_display_name"].value)
            if "ax_display_name" in cls_annots
            else cls_name
        )
        dom_grp = (
            str(cls_annots["ax_domain_group"].value) if "ax_domain_group" in cls_annots else None
        )

        props: list[dict[str, Any]] = []
        for s_name in sv.class_slots(cls_name, imports=False):
            slot = sv.induced_slot(s_name, cls_name)
            s_annots = slot.annotations or {}
            s_range = str(slot.range or "string")

            if s_range in all_classes:
                edge_nm = (
                    str(s_annots["ax_edge_name"].value)
                    if "ax_edge_name" in s_annots
                    else _normalize_edge_name(s_name)
                )
                card = (
                    str(s_annots["ax_cardinality"].value)
                    if "ax_cardinality" in s_annots
                    else ("MANY_TO_MANY" if slot.multivalued else "MANY_TO_ONE")
                )
                weight_raw = (
                    float(s_annots["ax_impact_weight"].value)
                    if "ax_impact_weight" in s_annots
                    else 0.6
                )
                edge_key = (
                    edge_nm,
                    _normalize_class_name(cls_name),
                    _normalize_class_name(s_range),
                )
                if edge_key not in seen_edges:
                    seen_edges.add(edge_key)
                    edge_types.append(
                        _make_proposed_edge(
                            name=edge_nm,
                            src_type_name=cls_name,
                            dst_type_name=s_range,
                            description=str(slot.description or ""),
                            cardinality=card,
                            impact_weight=weight_raw,
                        )
                    )
                continue

            allowed_vals: list[str] | None = None
            ax_dtype = _LINKML_TO_AX_TYPE.get(s_range.lower(), "STRING")
            if "ax_data_type" in s_annots:
                ax_dtype = str(s_annots["ax_data_type"].value).upper()
            elif s_range in all_enums:
                pvs = all_enums[s_range].permissible_values or {}
                allowed_vals = [str(k) for k in pvs]
                ax_dtype = "STRING"

            default_kind = (
                "METRIC"
                if ax_dtype in {"INT64", "FLOAT64", "DECIMAL"} and "ax_unit" in s_annots
                else "ATTRIBUTE"
            )
            p_kind = (
                str(s_annots["ax_property_kind"].value)
                if "ax_property_kind" in s_annots
                else default_kind
            )
            p_unit = str(s_annots["ax_unit"].value) if "ax_unit" in s_annots else None
            p_disp = (
                str(s_annots["ax_display_name"].value)
                if "ax_display_name" in s_annots
                else s_name
            )
            props.append(
                _make_proposed_property(
                    name=s_name,
                    data_type=ax_dtype,
                    display_name=p_disp,
                    description=str(slot.description or ""),
                    unit=p_unit,
                    kind=p_kind,
                    required=bool(slot.required),
                    allowed_values=allowed_vals,
                )
            )

        node_types.append(
            _make_proposed_node(
                name=cls_name,
                display_name=disp,
                description=str(cls_def.description or ""),
                properties=props,
                domain_group=dom_grp,
            )
        )

    if unmapped:
        warnings.append(f"unmapped_constructs: {', '.join(sorted(set(unmapped)))}")

    return {
        "node_types": node_types,
        "edge_types": edge_types,
        "mappings": [],
    }, warnings


def _import_owl_turtle(content: str) -> tuple[dict[str, Any], list[str]]:
    g = rdflib.Graph()
    try:
        g.parse(data=content, format="turtle")
    except Exception as exc:
        raise SidecarError(422, "PARSE_MALFORMED", f"invalid OWL Turtle: {exc}") from exc

    warnings: list[str] = []
    unmapped: list[str] = []

    for pred, label in (
        (OWL.unionOf, "owl:unionOf"),
        (OWL.intersectionOf, "owl:intersectionOf"),
        (OWL.equivalentClass, "owl:equivalentClass"),
        (OWL.disjointWith, "owl:disjointWith"),
        (OWL.inverseOf, "owl:inverseOf"),
    ):
        if any(g.triples((None, pred, None))):
            unmapped.append(label)

    # Collect declared classes (URI nodes, skip blank nodes)
    class_uris: dict[str, rdflib.URIRef] = {}
    for cls_type in (OWL.Class, RDFS.Class):
        for s in g.subjects(RDF.type, cls_type):
            if isinstance(s, rdflib.URIRef):
                lname = _local_name(s)
                if lname and not str(s).startswith("https://w3id.org/linkml/"):
                    class_uris[_normalize_class_name(lname)] = s

    class_props: dict[str, list[dict[str, Any]]] = {c: [] for c in class_uris}
    seen_class_props: dict[str, set[str]] = {c: set() for c in class_uris}
    edge_types: list[dict[str, Any]] = []
    seen_edges: set[tuple[str, str, str]] = set()

    def _desc_of(node: rdflib.term.Node) -> str:
        for pred in (RDFS.comment, rdflib.term.URIRef("http://purl.org/dc/terms/description")):
            for obj in g.objects(node, pred):
                return str(obj)
        return ""

    def _label_of(node: rdflib.term.Node, fallback: str) -> str:
        for pred in (
            RDFS.label,
            rdflib.term.URIRef("http://www.w3.org/2004/02/skos/core#prefLabel"),
        ):
            for obj in g.objects(node, pred):
                return str(obj)
        return fallback

    # Inspect OWL restrictions (`rdfs:subClassOf [ a owl:Restriction; owl:onProperty ... ]`)
    required_props: dict[tuple[str, str], bool] = {}
    for cls_name, cls_uri in list(class_uris.items()):
        for sup in g.objects(cls_uri, RDFS.subClassOf):
            if (sup, RDF.type, OWL.Restriction) in g:
                prop_uri = next(g.objects(sup, OWL.onProperty), None)
                if prop_uri is None:
                    continue
                target_cls = next(
                    (
                        o
                        for p in (OWL.allValuesFrom, OWL.someValuesFrom, OWL.onClass)
                        for o in g.objects(sup, p)
                    ),
                    None,
                )
                card_val = next(g.objects(sup, OWL.cardinality), None) or next(
                    g.objects(sup, OWL.minCardinality), None
                )
                if card_val is not None:
                    try:
                        if int(str(card_val)) >= 1:
                            p_key = _normalize_prop_name(_local_name(prop_uri))
                            required_props[(cls_name, p_key)] = True
                    except ValueError:
                        pass
                if isinstance(target_cls, rdflib.URIRef):
                    t_norm = _normalize_class_name(_local_name(target_cls))
                    if t_norm in class_uris:
                        edge_nm = _normalize_edge_name(_local_name(prop_uri))
                        ekey = (edge_nm, cls_name, t_norm)
                        if ekey not in seen_edges:
                            seen_edges.add(ekey)
                            edge_types.append(
                                _make_proposed_edge(
                                    name=edge_nm,
                                    src_type_name=cls_name,
                                    dst_type_name=t_norm,
                                    description=_desc_of(prop_uri),
                                )
                            )
                    else:
                        ax_dt = _XSD_TO_AX_TYPE.get(
                            str(target_cls),
                            _LINKML_TO_AX_TYPE.get(_local_name(target_cls).lower(), "STRING"),
                        )
                        pn = _normalize_prop_name(_local_name(prop_uri))
                        if pn not in seen_class_props[cls_name]:
                            seen_class_props[cls_name].add(pn)
                            class_props[cls_name].append(
                                _make_proposed_property(
                                    name=pn,
                                    data_type=ax_dt,
                                    display_name=_label_of(prop_uri, pn),
                                    description=_desc_of(prop_uri),
                                    required=required_props.get((cls_name, pn), False),
                                )
                            )
                elif card_val is None and next(g.objects(sup, OWL.maxCardinality), None) is None:
                    unmapped.append(f"owl:Restriction:{_local_name(prop_uri)}")

    # Inspect DatatypeProperty & ObjectProperty declarations
    for p_uri in set(g.subjects(RDF.type, OWL.ObjectProperty)) | set(
        g.subjects(RDF.type, OWL.DatatypeProperty)
    ) | set(g.subjects(RDF.type, RDF.Property)):
        if not isinstance(p_uri, rdflib.URIRef):
            continue
        p_local = _local_name(p_uri)
        doms = [d for d in g.objects(p_uri, RDFS.domain) if isinstance(d, rdflib.URIRef)]
        rngs = [r for r in g.objects(p_uri, RDFS.range) if isinstance(r, rdflib.URIRef)]

        has_scalar_range = any(
            str(r).startswith(("https://w3id.org/linkml/", str(XSD))) for r in rngs
        )
        has_ax_dtype = any(
            _local_name(pred) == "ax_data_type" for pred, _ in g.predicate_objects(p_uri)
        )
        is_obj_prop = (not has_scalar_range and not has_ax_dtype) and any(
            _normalize_class_name(_local_name(r)) in class_uris for r in rngs
        )
        if is_obj_prop and doms and rngs:
            edge_name_annot = next(
                (
                    str(obj)
                    for pred, obj in g.predicate_objects(p_uri)
                    if _local_name(pred) == "ax_edge_name"
                ),
                None,
            )
            for d in doms:
                src_n = _normalize_class_name(_local_name(d))
                for r in rngs:
                    dst_n = _normalize_class_name(_local_name(r))
                    if src_n not in class_uris:
                        class_uris[src_n] = d
                        class_props.setdefault(src_n, [])
                        seen_class_props.setdefault(src_n, set())
                    if dst_n not in class_uris:
                        class_uris[dst_n] = r
                        class_props.setdefault(dst_n, [])
                        seen_class_props.setdefault(dst_n, set())
                    edge_nm = _normalize_edge_name(edge_name_annot or p_local)
                    ekey = (edge_nm, src_n, dst_n)
                    if ekey not in seen_edges:
                        seen_edges.add(ekey)
                        edge_types.append(
                            _make_proposed_edge(
                                name=edge_nm,
                                src_type_name=src_n,
                                dst_type_name=dst_n,
                                description=_desc_of(p_uri),
                            )
                        )
        elif doms:
            ax_dt = "STRING"
            for r in rngs:
                if str(r) in _XSD_TO_AX_TYPE:
                    ax_dt = _XSD_TO_AX_TYPE[str(r)]
                    break
                if str(r).startswith("https://w3id.org/linkml/"):
                    ax_dt = _LINKML_TO_AX_TYPE.get(_local_name(r).lower(), "STRING")
                    break
            annot_map = {_local_name(pred): str(obj) for pred, obj in g.predicate_objects(p_uri)}
            if "ax_data_type" in annot_map:
                ax_dt = annot_map["ax_data_type"].upper()
            pn = _normalize_prop_name(p_local)
            for d in doms:
                src_n = _normalize_class_name(_local_name(d))
                if src_n not in class_uris:
                    class_uris[src_n] = d
                    class_props.setdefault(src_n, [])
                    seen_class_props.setdefault(src_n, set())
                if pn not in seen_class_props[src_n]:
                    seen_class_props[src_n].add(pn)
                    class_props[src_n].append(
                        _make_proposed_property(
                            name=pn,
                            data_type=ax_dt,
                            display_name=annot_map.get("ax_display_name") or _label_of(p_uri, pn),
                            description=_desc_of(p_uri),
                            unit=annot_map.get("ax_unit"),
                            kind=annot_map.get("ax_property_kind", "ATTRIBUTE"),
                            required=required_props.get((src_n, pn), False),
                        )
                    )

    node_types = [
        _make_proposed_node(
            name=c_name,
            display_name=_label_of(c_uri, c_name),
            description=_desc_of(c_uri),
            properties=class_props.get(c_name, []),
        )
        for c_name, c_uri in sorted(class_uris.items())
    ]

    if unmapped:
        warnings.append(f"unmapped_constructs: {', '.join(sorted(set(unmapped)))}")

    return {
        "node_types": node_types,
        "edge_types": edge_types,
        "mappings": [],
    }, warnings


def _json_schema_type_to_ax(prop_spec: dict[str, Any]) -> str:
    raw_t = prop_spec.get("type")
    if isinstance(raw_t, list):
        non_null = [t for t in raw_t if t != "null"]
        raw_t = non_null[0] if non_null else "string"
    fmt = str(prop_spec.get("format") or "").lower()
    if fmt == "date":
        return "DATE"
    if fmt in {"date-time", "datetime"}:
        return "TIMESTAMP"
    if raw_t == "integer":
        return "INT64"
    if raw_t == "number":
        return "FLOAT64"
    if raw_t == "boolean":
        return "BOOLEAN"
    if raw_t == "array":
        return "LIST"
    if raw_t == "object":
        return "STRUCT"
    return "STRING"


def _extract_ref_target(prop_spec: dict[str, Any]) -> str | None:
    if "$ref" in prop_spec:
        return _local_name(prop_spec["$ref"])
    items = prop_spec.get("items")
    if isinstance(items, dict) and "$ref" in items:
        return _local_name(items["$ref"])
    return None


def _import_json_schema(content: str) -> tuple[dict[str, Any], list[str]]:
    try:
        doc = orjson.loads(content)
    except orjson.JSONDecodeError as exc:
        try:
            doc = json.loads(content)
        except Exception:
            raise SidecarError(422, "PARSE_MALFORMED", f"invalid JSON Schema: {exc}") from exc

    if not isinstance(doc, dict):
        raise SidecarError(422, "PARSE_MALFORMED", "JSON Schema root must be an object")

    warnings: list[str] = []
    unmapped: list[str] = []
    for kw in ("oneOf", "anyOf", "allOf", "if", "then", "else", "patternProperties"):
        if kw in doc:
            unmapped.append(kw)

    defs = doc.get("$defs") or doc.get("definitions") or {}
    if not isinstance(defs, dict) or not defs:
        root_title = str(doc.get("title") or "RootEntity")
        defs = {root_title: doc}

    known_classes = {_normalize_class_name(k): k for k in defs}
    node_types: list[dict[str, Any]] = []
    edge_types: list[dict[str, Any]] = []
    seen_edges: set[tuple[str, str, str]] = set()

    for raw_cls, cls_body in defs.items():
        if not isinstance(cls_body, dict):
            continue
        cls_name = _normalize_class_name(raw_cls)
        req_set = set(cls_body.get("required") or [])
        props_obj = cls_body.get("properties") or {}
        if not isinstance(props_obj, dict):
            props_obj = {}

        props: list[dict[str, Any]] = []
        for p_name, p_spec in props_obj.items():
            if not isinstance(p_spec, dict):
                continue
            for kw in ("oneOf", "anyOf", "allOf"):
                if kw in p_spec:
                    unmapped.append(f"{cls_name}.{p_name}.{kw}")
            ref_target = _extract_ref_target(p_spec)
            if ref_target is not None:
                ref_cls = _normalize_class_name(ref_target)
                if ref_cls in known_classes:
                    edge_nm = _normalize_edge_name(p_name)
                    ekey = (edge_nm, cls_name, ref_cls)
                    if ekey not in seen_edges:
                        seen_edges.add(ekey)
                        is_arr = p_spec.get("type") == "array"
                        edge_types.append(
                            _make_proposed_edge(
                                name=edge_nm,
                                src_type_name=cls_name,
                                dst_type_name=ref_cls,
                                description=str(p_spec.get("description") or ""),
                                cardinality="ONE_TO_MANY" if is_arr else "MANY_TO_ONE",
                            )
                        )
                    continue

            allowed_vals = (
                [str(v) for v in p_spec["enum"]]
                if isinstance(p_spec.get("enum"), list)
                else None
            )
            props.append(
                _make_proposed_property(
                    name=p_name,
                    data_type=_json_schema_type_to_ax(p_spec),
                    display_name=str(p_spec.get("title") or p_name),
                    description=str(p_spec.get("description") or ""),
                    required=p_name in req_set,
                    allowed_values=allowed_vals,
                )
            )

        node_types.append(
            _make_proposed_node(
                name=cls_name,
                display_name=str(cls_body.get("title") or cls_name),
                description=str(cls_body.get("description") or ""),
                properties=props,
            )
        )

    if unmapped:
        warnings.append(f"unmapped_constructs: {', '.join(sorted(set(unmapped)))}")

    return {
        "node_types": node_types,
        "edge_types": edge_types,
        "mappings": [],
    }, warnings


def _import_shacl(content: str) -> tuple[dict[str, Any], list[str]]:
    g = rdflib.Graph()
    try:
        g.parse(data=content, format="turtle")
    except Exception as exc:
        raise SidecarError(422, "PARSE_MALFORMED", f"invalid SHACL Turtle: {exc}") from exc

    warnings: list[str] = []
    unmapped: list[str] = []
    for pred, label in (
        (SH["or"], "sh:or"),
        (SH["and"], "sh:and"),
        (SH.xone, "sh:xone"),
        (SH.sparql, "sh:sparql"),
    ):
        if any(g.triples((None, pred, None))):
            unmapped.append(label)

    node_shapes = list(g.subjects(RDF.type, SH.NodeShape))
    shape_to_class: dict[rdflib.term.Node, str] = {}
    for ns in node_shapes:
        target = next(g.objects(ns, SH.targetClass), None)
        raw_name = _local_name(target or ns)
        shape_to_class[ns] = _normalize_class_name(raw_name)

    known_classes = set(shape_to_class.values())
    node_types: list[dict[str, Any]] = []
    edge_types: list[dict[str, Any]] = []
    seen_edges: set[tuple[str, str, str]] = set()

    for ns in node_shapes:
        cls_name = shape_to_class[ns]
        desc = str(next(g.objects(ns, SH.description), "") or "")
        lbl = str(next(g.objects(ns, SH.name), "") or cls_name)

        props: list[dict[str, Any]] = []
        for p_shape in g.objects(ns, SH.property):
            path_term = next(g.objects(p_shape, SH.path), None)
            if path_term is None:
                continue
            p_local = _local_name(path_term)
            p_desc = str(next(g.objects(p_shape, SH.description), "") or "")
            p_name_lbl = str(next(g.objects(p_shape, SH.name), "") or p_local)
            min_cnt = next(g.objects(p_shape, SH.minCount), None)
            max_cnt = next(g.objects(p_shape, SH.maxCount), None)
            required = min_cnt is not None and int(str(min_cnt)) >= 1

            target_cls_term = next(g.objects(p_shape, SH["class"]), None) or next(
                g.objects(p_shape, SH.node), None
            )
            if target_cls_term is not None:
                dst_cls = _normalize_class_name(_local_name(target_cls_term))
                if dst_cls in known_classes or (target_cls_term, RDF.type, SH.NodeShape) in g:
                    edge_nm = _normalize_edge_name(p_local)
                    ekey = (edge_nm, cls_name, dst_cls)
                    if ekey not in seen_edges:
                        seen_edges.add(ekey)
                        card = (
                            "MANY_TO_ONE"
                            if max_cnt is not None and int(str(max_cnt)) == 1
                            else "MANY_TO_MANY"
                        )
                        edge_types.append(
                            _make_proposed_edge(
                                name=edge_nm,
                                src_type_name=cls_name,
                                dst_type_name=dst_cls,
                                description=p_desc,
                                cardinality=card,
                            )
                        )
                    continue

            dt_term = next(g.objects(p_shape, SH.datatype), None)
            ax_dt = _XSD_TO_AX_TYPE.get(str(dt_term), "STRING") if dt_term else "STRING"
            props.append(
                _make_proposed_property(
                    name=p_local,
                    data_type=ax_dt,
                    display_name=p_name_lbl,
                    description=p_desc,
                    required=required,
                )
            )

        node_types.append(
            _make_proposed_node(
                name=cls_name,
                display_name=lbl,
                description=desc,
                properties=props,
            )
        )

    if unmapped:
        warnings.append(f"unmapped_constructs: {', '.join(sorted(set(unmapped)))}")

    return {
        "node_types": node_types,
        "edge_types": edge_types,
        "mappings": [],
    }, warnings


def import_ontology(req: OntologyImportRequest) -> OntologyImportResponse:
    """Import LINKML_YAML, OWL_TURTLE, JSON_SCHEMA, or SHACL into a PROPOSED SchemaDoc."""
    content = req.content.strip()
    if not content:
        raise SidecarError(400, "INVALID_ARGUMENT", "ontology import content must not be empty")

    if req.format == "LINKML_YAML":
        schema_doc, warnings = _import_linkml_yaml(content)
    elif req.format == "OWL_TURTLE":
        schema_doc, warnings = _import_owl_turtle(content)
    elif req.format == "JSON_SCHEMA":
        schema_doc, warnings = _import_json_schema(content)
    elif req.format == "SHACL":
        schema_doc, warnings = _import_shacl(content)
    else:
        raise SidecarError(400, "INVALID_ARGUMENT", f"unsupported ontology format: {req.format!r}")

    return OntologyImportResponse(
        draft_id=None,
        schema_doc=schema_doc,
        warnings=warnings,
    )
