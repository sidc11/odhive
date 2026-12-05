-- Odoo 20.0: `ir_config_parameter.value` may be NULL, payment providers
-- have `is_live` instead of `state`, bank accounts an `account_number`.
CREATE TABLE ir_config_parameter (
    id serial PRIMARY KEY,
    key varchar NOT NULL,
    value text,
    create_uid integer,
    create_date timestamp without time zone,
    write_uid integer,
    write_date timestamp without time zone,
    CONSTRAINT ir_config_parameter_key_uniq UNIQUE (key)
);
CREATE TABLE payment_provider (
    id serial PRIMARY KEY,
    name jsonb NOT NULL,
    code varchar NOT NULL,
    is_live boolean,
    is_published boolean,
    active boolean,
    company_id integer NOT NULL
);
CREATE TABLE res_partner_bank (
    id serial PRIMARY KEY,
    active boolean,
    account_number varchar NOT NULL,
    sanitized_account_number varchar,
    holder_name varchar,
    partner_id integer NOT NULL REFERENCES res_partner (id) ON DELETE CASCADE,
    allow_out_payment boolean,
    bank_name varchar,
    street varchar,
    city varchar,
    bank_bic varchar,
    clearing_label_id integer NOT NULL,
    clearing_number varchar,
    sequence integer,
    company_id integer,
    CONSTRAINT res_partner_bank_unique_number UNIQUE (sanitized_account_number, partner_id)
);
INSERT INTO payment_provider (name, code, is_live, is_published, active, company_id) VALUES
    ('{"en_US": "Stripe"}', 'stripe', true, true, true, 1),
    ('{"en_US": "Adyen"}', 'adyen', false, false, true, 1),
    ('{"en_US": "Mollie"}', 'mollie', true, false, false, 1);
INSERT INTO res_partner_bank (active, account_number, sanitized_account_number, partner_id,
        bank_name, bank_bic, clearing_label_id, sequence) VALUES
    (true, 'BE71 0961 2345 6769', 'BE71096123456769', 1, 'BNP Paribas Fortis', 'GEBABEBB', 1, 10),
    (true, 'BE68 5390 0754 7034', 'BE68539007547034', 4, NULL, NULL, 1, 10),
    (false, 'GB29 NWBK 6016 1331 9268 19', 'GB29NWBK60161331926819', 6, NULL, NULL, 1, 10);
