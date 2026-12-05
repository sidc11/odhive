-- What `odoo-bin neutralize` does to these tables (base, mail, payment and
-- base_automation's webhook rows), as Odoo 19.0 / 20.0's `neutralize.sql`
-- files do it; the version's own payment statement and flag value are
-- appended by the test. OdHive's steps run after this.
UPDATE ir_mail_server SET active = false, smtp_user = NULL, smtp_pass = NULL;
INSERT INTO ir_mail_server (name, smtp_port, smtp_host, smtp_encryption, active, smtp_authentication)
    VALUES ('neutralization - disable emails', 1025, 'invalid', 'none', true, 'login');
UPDATE ir_cron SET active = false WHERE id NOT IN (
    SELECT res_id FROM ir_model_data
     WHERE model = 'ir.cron' AND name = 'autovacuum_job' AND module = 'base');
UPDATE ir_act_server SET webhook_url = 'neutralization - disable webhook' WHERE state = 'webhook';
UPDATE mail_template SET mail_server_id = NULL;
UPDATE fetchmail_server SET active = false;
DELETE FROM ir_config_parameter
 WHERE key IN ('mail.web_push_vapid_private_key', 'mail.web_push_vapid_public_key', 'mail.sfu_server_key');
TRUNCATE mail_push;
DELETE FROM mail_push_device;
