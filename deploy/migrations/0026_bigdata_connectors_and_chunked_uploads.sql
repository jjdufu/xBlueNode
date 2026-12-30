-- 0026_bigdata_connectors_and_chunked_uploads.sql：扩充大数据平台连接器枚举（HDFS / TRINO）

ALTER TABLE ds_connections DROP CONSTRAINT IF EXISTS ds_connections_connector_type_check;
ALTER TABLE ds_connections ADD CONSTRAINT ds_connections_connector_type_check CHECK (
    connector_type IN (
        'FILE_UPLOAD','S3','SFTP','HDFS',
        'POSTGRES','MYSQL','MSSQL','ORACLE','SQLITE','CLICKHOUSE',
        'DAMENG','KINGBASE','OPENGAUSS','OCEANBASE','TIDB','DORIS','STARROCKS','HIVE','TRINO',
        'MONGODB','REDIS','ELASTICSEARCH','CASSANDRA','HBASE','NEO4J',
        'INFLUXDB','TDENGINE','IOTDB',
        'KAFKA','MQTT','PULSAR',
        'REST_API','GRAPHQL','WEBHOOK','EXTENSION_FEED'
    )
);
