-- Tables of a client's Odoo 19 / 20 database that OdHive's safety steps and
-- the production check read or change, shaped after the model definitions
-- in the Odoo 19.0 and 20.0 sources: the columns those code paths touch,
-- the required ones around them, and the same keys and constraints. The
-- version files add what differs (payment providers, bank accounts) and
-- the data. Installed: base, mail, base_automation, auth_totp,
-- phone_validation, payment, account.
CREATE TABLE res_partner (
    id serial PRIMARY KEY,
    name varchar,
    company_id integer,
    parent_id integer REFERENCES res_partner (id) ON DELETE SET NULL,
    type varchar,
    active boolean,
    is_company boolean,
    email varchar,
    email_normalized varchar,
    phone varchar,
    phone_sanitized varchar,
    phone_blacklisted boolean,
    street varchar,
    street2 varchar,
    zip varchar,
    city varchar,
    vat varchar,
    comment text,
    create_date timestamp without time zone,
    write_date timestamp without time zone
);
CREATE INDEX res_partner__email_normalized_index ON res_partner (email_normalized)
    WHERE email_normalized IS NOT NULL;
CREATE TABLE res_company (
    id serial PRIMARY KEY,
    name varchar NOT NULL UNIQUE,
    partner_id integer NOT NULL REFERENCES res_partner (id) ON DELETE RESTRICT,
    email varchar,
    phone varchar
);
CREATE TABLE res_users (
    id serial PRIMARY KEY,
    login varchar NOT NULL,
    password varchar,
    partner_id integer NOT NULL REFERENCES res_partner (id) ON DELETE RESTRICT,
    company_id integer NOT NULL REFERENCES res_company (id) ON DELETE RESTRICT,
    active boolean DEFAULT true,
    share boolean,
    signature text,
    totp_secret varchar,
    create_date timestamp without time zone,
    write_date timestamp without time zone,
    CONSTRAINT res_users_login_key UNIQUE (login)
);
-- `res.users.apikeys` and `auth_totp.device` (`_auto = False`, made by
-- `init()` with the same statement).
CREATE TABLE res_users_apikeys (
    id serial PRIMARY KEY,
    name varchar NOT NULL,
    user_id integer NOT NULL REFERENCES res_users (id) ON DELETE CASCADE,
    scope varchar,
    expiration_date timestamp without time zone,
    index varchar(8) NOT NULL CHECK (char_length(index) = 8),
    key varchar NOT NULL,
    create_date timestamp without time zone DEFAULT (now() AT TIME ZONE 'utc')
);
CREATE INDEX res_users_apikeys_user_id_index_idx ON res_users_apikeys (user_id, index);
CREATE TABLE auth_totp_device (
    id serial PRIMARY KEY,
    name varchar NOT NULL,
    user_id integer NOT NULL REFERENCES res_users (id) ON DELETE CASCADE,
    scope varchar,
    expiration_date timestamp without time zone,
    index varchar(8) NOT NULL CHECK (char_length(index) = 8),
    key varchar NOT NULL,
    create_date timestamp without time zone DEFAULT (now() AT TIME ZONE 'utc')
);
CREATE INDEX auth_totp_device_user_id_index_idx ON auth_totp_device (user_id, index);
CREATE TABLE ir_mail_server (
    id serial PRIMARY KEY,
    name varchar NOT NULL,
    from_filter varchar,
    smtp_host varchar,
    smtp_port integer,
    smtp_authentication varchar NOT NULL,
    smtp_user varchar,
    smtp_pass varchar,
    smtp_encryption varchar NOT NULL,
    sequence integer,
    active boolean
);
CREATE TABLE fetchmail_server (
    id serial PRIMARY KEY,
    name varchar NOT NULL,
    active boolean,
    state varchar,
    server varchar,
    port integer,
    server_type varchar NOT NULL,
    "user" varchar,
    password varchar
);
CREATE TABLE ir_model_data (
    id serial PRIMARY KEY,
    name varchar NOT NULL,
    module varchar NOT NULL,
    model varchar NOT NULL,
    res_id integer
);
CREATE TABLE base_automation (
    id serial PRIMARY KEY,
    name jsonb NOT NULL,
    model_id integer NOT NULL,
    active boolean,
    trigger varchar NOT NULL
);
CREATE TABLE ir_act_server (
    id serial PRIMARY KEY,
    name jsonb NOT NULL,
    type varchar NOT NULL,
    state varchar NOT NULL,
    model_id integer NOT NULL,
    webhook_url varchar,
    base_automation_id integer REFERENCES base_automation (id) ON DELETE CASCADE
);
CREATE TABLE ir_cron (
    id serial PRIMARY KEY,
    ir_actions_server_id integer NOT NULL REFERENCES ir_act_server (id) ON DELETE RESTRICT,
    cron_name varchar,
    active boolean,
    interval_number integer NOT NULL,
    interval_type varchar NOT NULL,
    nextcall timestamp without time zone NOT NULL
);
CREATE TABLE mail_template (
    id serial PRIMARY KEY,
    name jsonb,
    mail_server_id integer REFERENCES ir_mail_server (id) ON DELETE SET NULL
);
CREATE TABLE mail_push_device (
    id serial PRIMARY KEY,
    partner_id integer NOT NULL REFERENCES res_partner (id) ON DELETE CASCADE,
    endpoint varchar NOT NULL UNIQUE,
    keys varchar NOT NULL
);
CREATE TABLE mail_push (
    id serial PRIMARY KEY,
    mail_push_device_id integer NOT NULL REFERENCES mail_push_device (id) ON DELETE CASCADE,
    payload text
);

INSERT INTO res_partner (id, name, type, active, is_company, email, email_normalized, phone,
        phone_sanitized, street, street2, zip, city, vat) VALUES
    (1, 'Client Co', 'contact', true, true, 'info@client.example', 'info@client.example',
        '+32 2 555 01 01', '+3225550101', 'Rue Haute 1', NULL, '1000', 'Brussels', 'BE0123456789'),
    (2, 'OdooBot', 'contact', false, false, 'odoobot@example.com', 'odoobot@example.com',
        NULL, NULL, NULL, NULL, NULL, NULL, NULL),
    (3, 'Administrator', 'contact', true, false, 'admin@client.example', 'admin@client.example',
        NULL, NULL, NULL, NULL, NULL, NULL, NULL),
    (4, 'Jane Doe', 'contact', true, false, '"Jane Doe" <jane@client.example>', 'jane@client.example',
        '+32 470 12 34 56', '+32470123456', 'Avenue Louise 54', 'Box 3', '1050', 'Ixelles', NULL),
    (5, 'Portal Pete', 'contact', true, false, 'pete@customer.example', 'pete@customer.example',
        NULL, NULL, 'Main Street 9', NULL, '2000', 'Antwerp', NULL),
    (6, 'Archived Vendor', 'contact', false, true, 'sales@vendor.example', 'sales@vendor.example',
        '+44 20 7946 0000', '+442079460000', NULL, 'Unit 4', NULL, 'London', NULL),
    (7, 'Invoice address', 'invoice', true, false, '', NULL, NULL, NULL, 'Rue Basse 2', NULL,
        '1000', 'Brussels', NULL);
UPDATE res_partner SET parent_id = 1 WHERE id IN (3, 4, 7);
SELECT setval('res_partner_id_seq', 7);
INSERT INTO res_company (id, name, partner_id, email) VALUES (1, 'Client Co', 1, 'info@client.example');
UPDATE res_partner SET company_id = 1;
INSERT INTO res_users (id, login, password, partner_id, company_id, active, share, totp_secret) VALUES
    (1, '__system__', NULL, 2, 1, false, false, NULL),
    (2, 'admin', '$pbkdf2-sha512$600000$c2FsdA$Y2xpZW50LWFkbWlu', 3, 1, true, false, 'JBSWY3DPEHPK3PXP'),
    (3, 'jane@client.example', '$pbkdf2-sha512$600000$c2FsdA$amFuZQ', 4, 1, true, false, NULL),
    (4, 'pete@customer.example', '$pbkdf2-sha512$600000$c2FsdA$cGV0ZQ', 5, 1, true, true, NULL),
    (5, 'left@client.example', '$pbkdf2-sha512$600000$c2FsdA$bGVmdA', 6, 1, false, false, 'KRSXG5CTMVRXEZLU');
SELECT setval('res_users_id_seq', 5);
INSERT INTO res_users_apikeys (name, user_id, scope, index, key) VALUES
    ('erp sync', 2, 'rpc', 'a1b2c3d4', '$pbkdf2-sha512$k1'),
    ('jane laptop', 3, NULL, 'e5f6a7b8', '$pbkdf2-sha512$k2');
INSERT INTO auth_totp_device (name, user_id, scope, index, key, expiration_date) VALUES
    ('Firefox on Linux', 2, 'browser', '0a0b0c0d', '$pbkdf2-sha512$d1', now() + interval '30 days');
INSERT INTO ir_mail_server (name, smtp_host, smtp_port, smtp_authentication, smtp_user,
        smtp_pass, smtp_encryption, sequence, active) VALUES
    ('Client SMTP', 'smtp.client.example', 587, 'login', 'odoo@client.example', 'secret',
        'starttls', 10, true),
    ('Old relay', 'relay.client.example', 25, 'login', NULL, NULL, 'none', 20, false);
INSERT INTO fetchmail_server (name, active, state, server, port, server_type, "user", password)
    VALUES ('Catch-all', true, 'done', 'imap.client.example', 993, 'imap', 'catchall', 'secret');
INSERT INTO base_automation (id, name, model_id, active, trigger) VALUES
    (1, '{"en_US": "Notify the CRM"}', 1, true, 'on_create_or_write'),
    (2, '{"en_US": "Tag new leads"}', 1, true, 'on_create'),
    (3, '{"en_US": "Old webhook"}', 1, false, 'on_write');
SELECT setval('base_automation_id_seq', 3);
INSERT INTO ir_act_server (id, name, type, state, model_id, webhook_url, base_automation_id) VALUES
    (1, '{"en_US": "Post to CRM"}', 'ir.actions.server', 'webhook', 1,
        'https://crm.client.example/hook', 1),
    (2, '{"en_US": "Set tag"}', 'ir.actions.server', 'object_write', 1, NULL, 2),
    (3, '{"en_US": "Old post"}', 'ir.actions.server', 'webhook', 1,
        'https://old.client.example/hook', 3),
    (4, '{"en_US": "Manual webhook"}', 'ir.actions.server', 'webhook', 1,
        'https://hooks.client.example/x', NULL),
    (5, '{"en_US": "Auto-vacuum"}', 'ir.actions.server', 'code', 1, NULL, NULL),
    (6, '{"en_US": "Mail queue"}', 'ir.actions.server', 'code', 1, NULL, NULL);
SELECT setval('ir_act_server_id_seq', 6);
INSERT INTO ir_cron (id, ir_actions_server_id, cron_name, active, interval_number, interval_type,
        nextcall) VALUES
    (1, 5, 'Base: Auto-vacuum internal data', true, 1, 'days', now()),
    (2, 6, 'Mail: Email Queue Manager', true, 1, 'hours', now());
INSERT INTO ir_model_data (name, module, model, res_id) VALUES
    ('autovacuum_job', 'base', 'ir.cron', 1), ('ir_cron_mail_scheduler_action', 'mail', 'ir.cron', 2);
INSERT INTO mail_template (name, mail_server_id) VALUES ('{"en_US": "Invoice"}', 1);
INSERT INTO mail_push_device (partner_id, endpoint, keys) VALUES
    (3, 'https://push.example/abc', '{"p256dh": "x"}');
INSERT INTO mail_push (mail_push_device_id, payload) VALUES (1, 'hello');
