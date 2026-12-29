#!/usr/bin/env python3
"""The projects of the usual frameworks, deployed as their own tools write them.

    cargo build --release -p hostrixd
    tools/frameworks.py                       # all of them, natively and in containers
    tools/frameworks.py --mode native next laravel
    tools/frameworks.py --list

Each project is made now, by the newest version of the tool of its framework
(`npx create-next-app`, `composer create-project`, `rails new`…), pushed as it
is to a real hostrixd, then asked through the proxy, as over HTTPS. What people
start from changes without asking HOSTRIX: this says so before they do.

Needs git, openssl, Docker (for the containers), and the tools of the frameworks
asked: Node.js, Python, PHP and Composer, Ruby, .NET, and nothing but the
standard library of Python for itself.
"""

import argparse
import concurrent.futures
import dataclasses
import http.client
import json
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import tempfile
import time

import load
from load import EMAIL, PASSWORD, Load, say

BOTH = ("native", "container")
NPX = "npx --yes"
# Made beside, as it wants a new folder, and without what it installs.
NX = (NPX + " create-nx-workspace@latest nx {} --unitTestRunner=none --e2eTestRunner=none --nxCloud=skip "
      "--no-interactive --skipGit --pm=npm > /dev/null && rm -rf nx/node_modules nx/.nx && mv nx/* nx/.[a-z]* . && rmdir nx")


@dataclasses.dataclass
class Project:
    """How it is made, in an empty folder, and what it then answers."""

    make: str = ""
    files: dict = dataclasses.field(default_factory=dict)
    path: str = "/"
    says: str = ""
    modes: tuple = BOTH
    env: dict = dataclasses.field(default_factory=dict)
    # Sends every visitor to its address over HTTPS, that it has to know.
    to_https: bool = False
    # What HOSTRIX proposes, that is accepted once deployed, before it is again.
    accepted: tuple = ()
    # It does not start without its keys, that HOSTRIX says, then makes.
    keys: bool = False
    # The service it talks to, whose database HOSTRIX makes and gives it.
    database: str = ""


DOCKERFILE_NODE = """FROM node:lts-slim
WORKDIR /srv
{user}COPY . .
EXPOSE 3000
CMD ["node", "server.js"]
"""
# Listens on its own port, whatever $PORT is, and writes beside itself.
WRITES = """require("fs").appendFileSync("visits.txt", "1");
require("http").createServer((_, answer) => answer.end("user " + process.getuid())).listen(3000);
"""

# A Java project of two modules: the one that answers, and the one it uses.
WORDS_MODULE = (
    "package words;\n\npublic class Words {\n"
    '    public static String hello() { return "Hello modules"; }\n}\n'
)
SPRING_MODULE = (
    "package web;\n\nimport org.springframework.boot.SpringApplication;\n"
    "import org.springframework.boot.autoconfigure.SpringBootApplication;\n"
    "import org.springframework.web.bind.annotation.*;\n\n"
    "@SpringBootApplication\n@RestController\npublic class App {\n"
    '    @GetMapping("/")\n    String home() { return words.Words.hello(); }\n\n'
    "    public static void main(String[] args) { SpringApplication.run(App.class, args); }\n}\n"
)
MAVEN_MODULE = (
    "<project>\n  <modelVersion>4.0.0</modelVersion>\n"
    "  <parent>\n    <groupId>shop</groupId>\n    <artifactId>shop</artifactId>\n    <version>1</version>\n  </parent>\n"
    "  <artifactId>{name}</artifactId>\n{more}</project>\n"
)

PROJECTS = {
    # Node.js.
    "express": Project(
        files={
            "package.json": '{"name":"app","scripts":{"start":"node index.js"},"dependencies":{"express":"*"}}',
            "index.js": 'const app = require("express")();\n'
                        'app.set("trust proxy", true);\n'
                        'app.get("/", (q, r) => r.send(`Hello ${q.protocol} ${process.env.NODE_ENV}`));\n'
                        "app.listen(process.env.PORT || 3000);\n",
        },
        says="Hello https production"),
    "next": Project(make=f"{NPX} create-next-app@latest . --yes --skip-install --disable-git", says="<html"),
    "vite": Project(make=f"{NPX} create-vite@latest . --template react --no-interactive", path="/deep/link", says='id="root"'),
    # Nx: what is built is not in the folder of the application, which has no script.
    "nx-angular": Project(make=NX.format("--preset=angular-monorepo --appName=shop --ssr=false"),
                          files={"hostrix.toml": '[app]\nroot = "apps/shop"\n'}, path="/products", says="<app-root"),
    # Rendered by a server: its first page may only lead to another.
    "nx-angular-ssr": Project(make=NX.format("--preset=angular-monorepo --appName=shop --ssr=true"),
                              files={"hostrix.toml": '[app]\nroot = "apps/shop"\n'}, says="<app-root"),
    "nx-nest": Project(make=NX.format("--preset=nest --appName=api --docker=false --workspaces=false"), path="/api", says="Hello API"),
    "nx-next": Project(make=NX.format("--preset=next --appName=web --style=css --workspaces=false"), says="<html"),
    "nx-react": Project(make=NX.format("--preset=react-monorepo --appName=shop --bundler=vite"),
                        files={"hostrix.toml": '[app]\nroot = "apps/shop"\n'}, path="/deep/link", says='id="root"'),
    "nx-express": Project(make=NX.format("--preset=node-monorepo --appName=api --framework=express --docker=false"), says="Hello API"),
    "astro": Project(make=f"{NPX} create-astro@latest . --template minimal --no-install --no-git --yes", says="<html"),
    "angular": Project(
        make=f"{NPX} @angular/cli@latest new app --directory . --defaults --skip-git --skip-install --ssr",
        says="ng-version"),
    "nest": Project(make=f"{NPX} @nestjs/cli@latest new . --skip-git --skip-install --package-manager npm", says="Hello World!"),
    # Their migrations are in the repository, their database is not: HOSTRIX makes it.
    "prisma": Project(
        make="npm install --no-audit --no-fund prisma@latest > /dev/null && "
             "npx prisma orm init --target postgres --authoring psl --yes --no-interactive > /dev/null 2>&1 && "
             "npx prisma migration plan --name first --no-interactive > /dev/null 2>&1 && rm -rf node_modules",
        files={"package.json": '{"private":true,"type":"module","scripts":{"start":"node server.ts"}}',
               "server.ts": 'import { createServer } from "node:http";\nimport { db } from "./src/prisma/db.ts";\n\n'
                            "createServer(async (_, answer) => {\n"
                            '  const nobody = await db.orm.public.User.where({ email: "nobody" }).first();\n'
                            "  answer.end(`Hello ${nobody}`);\n}).listen(process.env.PORT);\n"},
        says="Hello null", accepted=("deploy.command",), database="service.postgresql"),
    "prisma-7": Project(
        files={"package.json": '{"private":true,"scripts":{"build":"prisma generate","start":"node server.js"},'
                               '"dependencies":{"@prisma/adapter-pg":"^7","@prisma/client":"^7","prisma":"^7"}}',
               "prisma.config.ts": 'import { defineConfig } from "prisma/config";\n\nexport default defineConfig({\n'
                                   '  schema: "prisma/schema.prisma",\n  migrations: { path: "prisma/migrations" },\n'
                                   '  datasource: { url: process.env["DATABASE_URL"] },\n});\n',
               "prisma/schema.prisma": 'generator client {\n  provider = "prisma-client-js"\n}\n\n'
                                       'datasource db {\n  provider = "postgresql"\n}\n\n'
                                       "model Word {\n  id   Int    @id @default(autoincrement())\n  said String\n}\n",
               "prisma/migrations/migration_lock.toml": 'provider = "postgresql"\n',
               "prisma/migrations/20260101000000_first/migration.sql":
                   'CREATE TABLE "Word" ("id" SERIAL NOT NULL, "said" TEXT NOT NULL, '
                   'CONSTRAINT "Word_pkey" PRIMARY KEY ("id"));\n'
                   """INSERT INTO "Word" ("said") VALUES ('Hello from its database');\n""",
               "server.js": 'const { PrismaPg } = require("@prisma/adapter-pg");\n'
                            'const { PrismaClient } = require("@prisma/client");\n'
                            "const adapter = new PrismaPg({ connectionString: process.env.DATABASE_URL });\n"
                            "const words = new PrismaClient({ adapter }).word;\n"
                            'require("http").createServer(async (_, answer) => {\n'
                            "  const first = await words.findFirst().catch((error) => ({ said: String(error) }));\n"
                            "  answer.end(first.said);\n}).listen(process.env.PORT);\n"},
        make="npm install --package-lock-only --no-audit --no-fund > /dev/null",
        says="Hello from its database", accepted=("deploy.command",), database="service.postgresql"),
    # A CMS, whose keys and data are given to it.
    "strapi": Project(
        make=f"{NPX} create-strapi-app@latest made --quickstart --no-run --skip-cloud --no-install --no-git-init "
             "--no-example --typescript --use-npm < /dev/null > /dev/null && rm -rf made/node_modules made/.env && "
             "mv made/* made/.[a-z]* . && rmdir made",
        path="/admin", says="strapi", keys=True),
    # Deno.
    "deno": Project(
        files={"deno.json": '{"imports": {"hono": "npm:hono@4"}}',
               "main.ts": 'import { Hono } from "hono";\n\nconst app = new Hono();\n'
                          'app.get("/", (c) => c.text("Hello Deno"));\nDeno.serve(app.fetch);\n'},
        says="Hello Deno"),
    "fresh": Project(make=f"{NPX} deno run -Ar jsr:@fresh/init --force .", says="<html"),
    "nuxt-2": Project(
        files={"package.json": '{"scripts":{"build":"nuxt build"},"dependencies":{"nuxt":"^2.15.8","webpack":"^4.46.0"}}',
               "pages/index.vue": "<template><p>Hello Nuxt 2</p></template>\n"},
        says="Hello Nuxt 2"),
    # Several packages in one repository.
    "workspace-npm": Project(
        files={"package.json": '{"private":true,"workspaces":["apps/*","packages/*"]}',
               "packages/words/package.json": '{"name":"@shop/words","version":"1.0.0","main":"dist/index.js",'
                                              '"scripts":{"build":"mkdir -p dist && cp index.js dist"}}',
               "packages/words/index.js": 'module.exports = "Hello workspace";\n',
               "apps/api/package.json": '{"name":"@shop/api","version":"1.0.0","scripts":{"start":"node server.js"},'
                                        '"dependencies":{"express":"*","@shop/words":"*"}}',
               "apps/api/server.js": 'const app = require("express")();\n'
                                     'app.get("/", (_, answer) => answer.send(require("@shop/words")));\n'
                                     "app.listen(process.env.PORT);\n"},
        says="Hello workspace"),
    "workspace-next": Project(
        make=f"mkdir apps && {NPX} create-next-app@latest apps/web --yes --skip-install --disable-git",
        files={"package.json": '{"private":true,"workspaces":["apps/*"]}'},
        says="<html"),
    "turborepo": Project(
        files={"package.json": '{"private":true,"packageManager":"pnpm@10.18.0","devDependencies":{"turbo":"^2"}}',
               "pnpm-workspace.yaml": 'packages:\n  - "apps/*"\n  - "packages/*"\n',
               "turbo.json": '{"tasks":{"build":{"dependsOn":["^build"],"outputs":["dist/**"]}}}',
               "packages/words/package.json": '{"name":"@shop/words","version":"1.0.0","type":"module","main":"dist/index.js",'
                                              '"scripts":{"build":"mkdir -p dist && cp index.js dist"}}',
               "packages/words/index.js": 'export default "Hello Turborepo";\n',
               "apps/web/package.json": '{"name":"web","version":"1.0.0","type":"module","scripts":{"build":"vite build"},'
                                        '"dependencies":{"@shop/words":"workspace:*"},"devDependencies":{"vite":"*"}}',
               "apps/web/index.html": "<title>page</title>\n",
               "apps/web/vite.config.js": 'import words from "@shop/words";\n\nexport default {\n'
                                          '  plugins: [{ name: "words", transformIndexHtml: (page) => page.replace("page", words) }],\n};\n'},
        says="Hello Turborepo"),
    # Sites made from other files.
    # As they were made a few years ago.
    "webpack-4": Project(
        files={"package.json": '{"scripts": {"dev": "webpack-dev-server", "build": "webpack --mode production && cp page.html dist/index.html"}, '
                               '"devDependencies": {"webpack": "4.41.5", "webpack-cli": "3.3.12"}}',
               "webpack.config.js": "module.exports = {};\n", "src/index.js": 'document.title = "x";\n',
               "page.html": "Hello webpack 4\n"},
        make="npm install --package-lock-only --lockfile-version 1", says="Hello webpack 4"),
    "node-sass": Project(
        files={"package.json": '{"scripts": {"build": "node-sass a.scss a.css", "start": "node index.js"}, '
                               '"devDependencies": {"node-sass": "4.14.1"}}',
               "a.scss": 'a { b { content: "Hello node-sass"; } }\n',
               "index.js": 'const css = require("fs").readFileSync("a.css");\n'
                           'require("http").createServer((_, r) => r.end(css)).listen(process.env.PORT);\n'},
        make="npm install --package-lock-only --lockfile-version 1", says="Hello node-sass"),
    "next-11": Project(
        files={"package.json": '{"scripts": {"build": "next build", "start": "next start"}, '
                               '"dependencies": {"next": "11.1.4", "react": "17", "react-dom": "17"}}',
               "pages/index.js": 'export default function Home() {\n  return "Hello Next.js 11";\n}\n'},
        make="npm install --package-lock-only", says="Hello Next.js 11"),
    "pnpm-7": Project(
        files={"package.json": '{"scripts": {"start": "node index.js"}, "dependencies": {"express": "4"}}',
               "index.js": 'require("express")().get("/", (_, r) => r.send("Hello pnpm 7")).listen(process.env.PORT)\n'},
        make="npx --yes pnpm@7 install --lockfile-only", says="Hello pnpm 7"),
    "webpack": Project(
        files={"package.json": '{"scripts":{"start":"webpack-dev-server","build":"webpack --mode production"},'
                               '"devDependencies":{"webpack":"*","webpack-cli":"*","html-webpack-plugin":"*"}}',
               "webpack.config.js": 'const Page = require("html-webpack-plugin");\nmodule.exports = {\n'
                                    '  output: {\n    path: require("path").resolve(__dirname, "./site"),\n  },\n'
                                    '  plugins: [new Page({ title: "Hello webpack" })],\n};\n',
               "src/index.js": "console.log(1);\n"},
        says="Hello webpack"),
    "sphinx": Project(
        files={"conf.py": 'project = "app"\n', "index.rst": "Hello Sphinx\n============\n\nWords.\n"}, says="Hello Sphinx"),
    "pelican": Project(
        files={"pelicanconf.py": 'SITENAME = "Hello Pelican"\nTIMEZONE = "UTC"\n',
               "content/first.md": "Title: First\nDate: 2026-01-01\n\nWords.\n"},
        says="Hello Pelican"),
    "middleman": Project(
        files={"Gemfile": 'source "https://rubygems.org"\ngem "middleman"\n',
               "config.rb": 'set :build_dir, "public"\n', "source/index.html.erb": "Hello <%= :Middleman %>\n"},
        says="Hello Middleman", modes=("container",)),
    "nanoc": Project(
        files={"Gemfile": 'source "https://rubygems.org"\ngem "nanoc"\n', "nanoc.yaml": "output_dir: public\n",
               "Rules": 'compile "/**/*" do\n  write item.identifier.to_s\nend\n', "content/index.html": "Hello nanoc\n"},
        says="Hello nanoc", modes=("container",)),
    # Python.
    # As they were pinned in 2022.
    "pandas-1": Project(
        files={"requirements.txt": "Flask==2.0.1\nWerkzeug==2.0.3\nnumpy==1.23.5\npandas==1.5.3\ngunicorn==20.1.0\n",
               "app.py": "import pandas\nfrom flask import Flask\n\napp = Flask(__name__)\n\n\n"
                         '@app.route("/")\ndef hello():\n    return "Hello pandas " + pandas.__version__\n'},
        says="Hello pandas 1.5.3"),
    "django-3": Project(
        files={"requirements.txt": "Django==3.2.16\npsycopg2-binary==2.9.3\ngunicorn==20.1.0\n",
               "manage.py": "import os\nimport sys\n\nfrom django.core.management import execute_from_command_line\n\n"
                            'os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")\n'
                            "execute_from_command_line(sys.argv)\n",
               "shop/__init__.py": "",
               "shop/settings.py": 'import psycopg2\n\nSECRET_KEY = psycopg2.__version__\nALLOWED_HOSTS = ["*"]\n'
                                   'INSTALLED_APPS = ["django.contrib.contenttypes"]\nROOT_URLCONF = "shop.urls"\nWSGI_APPLICATION = "shop.wsgi.application"\n',
               "shop/urls.py": "from django.http import HttpResponse\nfrom django.urls import path\n\n"
                               'urlpatterns = [path("", lambda _: HttpResponse("Hello Django 3"))]\n',
               "shop/wsgi.py": "import os\n\nfrom django.core.wsgi import get_wsgi_application\n\n"
                               'os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")\n'
                               "application = get_wsgi_application()\n"},
        says="Hello Django 3"),
    # Its table, and the row it shows, are made by its migration alone.
    "django-postgres": Project(
        files={"requirements.txt": "Django\ngunicorn\ndj-database-url\npsycopg[binary]\n",
               "manage.py": "import os\nimport sys\n\nfrom django.core.management import execute_from_command_line\n\n"
                            'os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")\n'
                            "execute_from_command_line(sys.argv)\n",
               "shop/__init__.py": "",
               "shop/settings.py": "import os\n\nimport dj_database_url\n\n"
                                   'SECRET_KEY = "for a trial"\nALLOWED_HOSTS = ["*"]\n'
                                   'INSTALLED_APPS = ["django.contrib.contenttypes", "django.contrib.auth"]\n'
                                   'ROOT_URLCONF = "shop.urls"\nWSGI_APPLICATION = "shop.wsgi.application"\n'
                                   'DATABASES = {"default": dj_database_url.parse(os.environ["DATABASE_URL"])}\n',
               "shop/urls.py": "from django.contrib.auth.models import Permission\nfrom django.http import HttpResponse\n"
                               "from django.urls import path\n\n"
                               'urlpatterns = [path("", lambda _: HttpResponse(f"Hello {Permission.objects.count()} kept"))]\n',
               "shop/wsgi.py": "import os\n\nfrom django.core.wsgi import get_wsgi_application\n\n"
                               'os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")\n'
                               "application = get_wsgi_application()\n"},
        says="Hello 16 kept", accepted=("deploy.command",), database="service.postgresql"),
    "django-migrated": Project(
        files={"requirements.txt": "Django\ngunicorn\n",
               "hostrix.toml": '[run]\nvolumes = { data = "/data" }\n',
               "manage.py": "import os\nimport sys\n\nfrom django.core.management import execute_from_command_line\n\n"
                            'os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")\n'
                            "execute_from_command_line(sys.argv)\n",
               "shop/__init__.py": "", "shop/migrations/__init__.py": "",
               "shop/settings.py": 'SECRET_KEY = "for a trial"\nALLOWED_HOSTS = ["*"]\nINSTALLED_APPS = ["shop"]\n'
                                   'ROOT_URLCONF = "shop.urls"\nWSGI_APPLICATION = "shop.wsgi.application"\n'
                                   'DEFAULT_AUTO_FIELD = "django.db.models.BigAutoField"\n'
                                   'DATABASES = {"default": {"ENGINE": "django.db.backends.sqlite3", "NAME": "/data/shop.db"}}\n',
               "shop/models.py": "from django.db import models\n\n\nclass Word(models.Model):\n"
                                 "    said = models.CharField(max_length=40)\n",
               "shop/migrations/0001_initial.py":
                   "from django.db import migrations, models\n\n\ndef first(apps, _):\n"
                   '    apps.get_model("shop", "Word").objects.create(said="Hello migrated")\n\n\n'
                   "class Migration(migrations.Migration):\n    initial = True\n    operations = [\n"
                   '        migrations.CreateModel("Word", [("id", models.BigAutoField(primary_key=True)),'
                   ' ("said", models.CharField(max_length=40))]),\n        migrations.RunPython(first),\n    ]\n',
               "shop/urls.py": "from django.http import HttpResponse\nfrom django.urls import path\n\n"
                               "from shop.models import Word\n\n"
                               'urlpatterns = [path("", lambda _: HttpResponse(Word.objects.get().said))]\n',
               "shop/wsgi.py": "import os\n\nfrom django.core.wsgi import get_wsgi_application\n\n"
                               'os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop.settings")\n'
                               "application = get_wsgi_application()\n"},
        says="Hello migrated", accepted=("deploy.command",), modes=("container",)),
    "flask": Project(
        files={"requirements.txt": "flask\n",
               "app.py": "from flask import Flask\n\napp = Flask(__name__)\n\n\n"
                         '@app.route("/")\ndef hello():\n    return "Hello, World!"\n'},
        says="Hello, World!"),
    "fastapi": Project(
        files={"requirements.txt": "fastapi[standard]\n",
               "main.py": "from fastapi import FastAPI, Request\n\napp = FastAPI()\n\n\n"
                          '@app.get("/")\ndef root(request: Request):\n    return {"at": str(request.base_url)}\n'},
        says="https://fastapi-"),
    "django": Project(
        make="python3 -m venv ../venv && ../venv/bin/pip install -q django && ../venv/bin/django-admin startproject mysite . "
             "&& sed -i 's/^ALLOWED_HOSTS = .*/ALLOWED_HOSTS = [\"*\"]/' mysite/settings.py && echo django > requirements.txt",
        says="install worked successfully"),
    # PHP.
    # Of 2021, with the packages that go with its PHP.
    "laravel-8": Project(
        make="composer create-project --quiet --no-install --no-scripts --ignore-platform-reqs 'laravel/laravel:^8' . && "
             "composer config platform.php 8.1.30 && composer config audit.block-insecure false && "
             "composer update --quiet --no-install --no-scripts --no-audit --ignore-platform-req='ext-*' && "
             "composer config --unset platform && composer config --unset audit && rm package.json webpack.mix.js",
        says="<title>Laravel</title>", modes=("container",),
        env={"APP_KEY": "base64:a2tra2tra2tra2tra2tra2tra2tra2tra2tra2tra2s=",
             "SESSION_DRIVER": "cookie"}),
    "laravel": Project(
        make="composer create-project --quiet --no-install --no-scripts laravel/laravel .",
        says="<html",
        env={"APP_KEY": "base64:a2tra2tra2tra2tra2tra2tra2tra2tra2tra2tra2s=",
             "SESSION_DRIVER": "file", "CACHE_STORE": "file"}),
    "php-web": Project(
        files={"composer.json": "{}", "web/index.php": '<?php echo "Hello from ", basename(__DIR__);\n'}, says="Hello from web"),
    "php-extensions": Project(
        files={"composer.json": '{"require": {"ext-redis": "*", "ext-gd": "*"}}',
               "public/index.php": '<?php echo "Hello ", class_exists("Redis"), function_exists("gd_info");\n'},
        says="Hello 11", modes=("container",)),
    "php": Project(files={"index.php": '<?php echo "Hello PHP";\n'}, says="Hello PHP"),
    # With programs of the system, that its image has.
    "programs": Project(
        files={"requirements.txt": "flask\nweasyprint\npytesseract\npdf2image\npydub\n",
               "app.py": "import pdf2image\nimport pydub.utils\nimport pytesseract\nimport weasyprint\n"
                         "from flask import Flask\n\napp = Flask(__name__)\n\n\n"
                         '@app.route("/")\ndef hello():\n'
                         '    pdf = weasyprint.HTML(string="<h1>Written</h1>").write_pdf()\n'
                         "    read = pytesseract.image_to_string(pdf2image.convert_from_bytes(pdf)[0])\n"
                         '    return "Hello " + read.strip() + " " + str(pydub.utils.which("ffmpeg"))\n'},
        says="Hello Written /usr/bin/ffmpeg", modes=("container",)),
    "puppeteer": Project(
        files={"package.json": '{"name": "app", "scripts": {"start": "node index.js"}, "dependencies": {"puppeteer": "^24"}}\n',
               "index.js": 'const puppeteer = require("puppeteer");\n'
                           'require("http").createServer(async (_, response) => {\n'
                           '  const browser = await puppeteer.launch({ args: ["--no-sandbox"] });\n'
                           "  const page = await browser.newPage();\n"
                           '  await page.setContent("<title>Hello browser</title>");\n'
                           "  response.end(await page.title());\n"
                           "  await browser.close();\n"
                           "}).listen(process.env.PORT);\n"},
        says="Hello browser", modes=("container",)),
    # A process beside the site, that writes what the site shows.
    "workers": Project(
        files={"package.json": '{"name": "app"}\n',
               "Procfile": "release: echo \"First, the $HOSTRIX_PROCESS. \" > /data/said\n"
                           "web: node web.js\nworker: node worker.js\n",
               "hostrix.toml": '[run]\nvolumes = { data = "/data" }\n',
               "web.js": 'const fs = require("fs");\n'
                         'const said = "/data/said";\n'
                         'require("http").createServer((_, response) => {\n'
                         '  response.end(fs.readFileSync(said, "utf8").replace("\\n", ""));\n'
                         "}).listen(process.env.PORT);\n",
               # It ends well, and is started again: it writes more the second time.
               "worker.js": 'const fs = require("fs");\n'
                            'fs.appendFileSync("/data/said", "Hello from the " + process.env.HOSTRIX_PROCESS + ". ");\n'
                            "setTimeout(() => {}, fs.statSync(\"/data/said\").size > 50 ? 1e8 : 1000);\n"},
        says="First, the release. Hello from the worker. Hello from the worker.", modes=("container",)),
    # Made for another host: only its file says how it starts, and what is beside it.
    "from-render": Project(
        files={"package.json": '{"name": "app"}\n',
               "hostrix.toml": '[run]\nvolumes = { data = "/data" }\n',
               "render.yaml": "services:\n  - type: web\n    name: app\n    startCommand: node web.js Hello\n"
                              "    preDeployCommand: echo first > /data/said\n    healthCheckPath: /up\n"
                              "  - { type: worker, name: Jobs, startCommand: node jobs.js }\n",
               "web.js": 'const fs = require("fs");\n'
                         'const said = () => fs.existsSync("/data/said") ? fs.readFileSync("/data/said", "utf8") : "";\n'
                         'require("http").createServer((request, response) => {\n'
                         "  response.end(process.argv[2] + \" \" + said().split(\"\\n\").join(\" \"));\n"
                         "}).listen(process.env.PORT);\n",
               "jobs.js": 'require("fs").appendFileSync("/data/said", "then jobs\\n");\nsetTimeout(() => {}, 1e8);\n'},
        says="Hello first then jobs", accepted=("deploy.command", "workers.jobs"), modes=("container",)),
    # What an hour runs writes what the page says.
    "every-minute": Project(
        files={"package.json": '{"name": "app"}\n', "Procfile": "web: node web.js\n",
               "hostrix.toml": '[run]\nvolumes = { data = "/data" }\n\n[[triggers]]\nschedule = "* * * * *"\n'
                               'command = "echo Hello from the $HOSTRIX_PROCESS > /data/said"\n',
               "web.js": 'const fs = require("fs");\n'
                         'require("http").createServer((_, response) => {\n'
                         '  response.end(fs.existsSync("/data/said") ? fs.readFileSync("/data/said") : "Not yet");\n'
                         "}).listen(process.env.PORT);\n"},
        says="Hello from the task", modes=("container",)),
    # Nobody visits it: it runs, and goes on.
    "bot": Project(
        files={"package.json": '{"name": "app", "scripts": {"start": "node bot.js"}, "dependencies": {"discord.js": "^14"}}\n',
               "bot.js": 'const { Client } = require("discord.js");\n'
                         "const client = new Client({ intents: [] });\n"
                         'console.log("no token here", typeof client.login);\n'
                         "setInterval(() => {}, 1000);\n"},
        path=None),
    "worker-alone": Project(
        files={"package.json": '{"name": "app"}\n', "Procfile": "worker: node jobs.js\n",
               "jobs.js": "setInterval(() => {}, 1000);\n"},
        path=None),
    # Ruby.
    # Its gems come ready for the Ruby of their time only.
    "sinatra-pinned": Project(
        files={"Gemfile": 'source "https://rubygems.org"\ngem "sinatra"\ngem "puma"\ngem "rackup"\n'
                          'gem "nokogiri", "1.18.3"\n',
               "config.ru": 'require "sinatra"\nrequire "nokogiri"\nget("/") { "Hello nokogiri #{Nokogiri::VERSION}" }\n'
                            "run Sinatra::Application\n"},
        make="gem install --silent --no-document --install-dir ../gems bundler && "
             "GEM_HOME=$PWD/../gems ../gems/bin/bundle lock --add-platform x86_64-linux", says="Hello nokogiri 1.18.3", modes=("container",)),
    "rails": Project(
        make="gem install --silent --no-document --install-dir ../gems rails && "
             "GEM_HOME=$PWD/../gems ../gems/bin/rails new . --name=app --minimal --skip-git --skip-bundle --skip-docker "
             "&& rm -rf .git",
        # The page that says it is well: there is no other yet.
        path="/up", says="green", env={"SECRET_KEY_BASE": "0" * 64}, modes=("container",)),
    # Elixir, as its own image makes it.
    "phoenix": Project(
        make="docker run --rm -v $PWD:/app -w /app docker.io/library/elixir:latest sh -c '"
             "mix local.hex --force && mix archive.install hex phx_new --force && "
             "yes | mix phx.new . --app shop --no-ecto --no-install && chown -R '$(id -u)' .'",
        # Where it says it is: by the name of the application.
        env={"SECRET_KEY_BASE": "0" * 64}, to_https=True, modes=("container",)),
    # Others.
    "gin": Project(
        make="go mod tidy",
        files={"go.mod": "module example.com/app\n\ngo 1.25\n",
               "main.go": 'package main\n\nimport "github.com/gin-gonic/gin"\n\nfunc main() {\n\tr := gin.Default()\n'
                          '\tr.GET("/", func(c *gin.Context) { c.String(200, "Hello Gin") })\n\tr.Run()\n}\n'},
        says="Hello Gin"),
    "axum": Project(
        files={"Cargo.toml": '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2024"\n\n[dependencies]\n'
                             'axum = "*"\ntokio = { version = "1", features = ["full"] }\n',
               "src/main.rs": 'use axum::{Router, routing::get};\n\n#[tokio::main]\nasync fn main() {\n'
                              '    let app = Router::new().route("/", get(|| async { "Hello Axum" }));\n'
                              '    let port = std::env::var("PORT").unwrap();\n'
                              '    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{port}")).await.unwrap();\n'
                              "    axum::serve(listener, app).await.unwrap();\n}\n"},
        says="Hello Axum"),
    # Pinned before Rust 1.80, that refuses this `time`.
    "rust-2023": Project(
        files={"Cargo.toml": '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2021"\n\n'
                             '[dependencies]\ntime = "=0.3.30"\n',
               "src/main.rs": "use std::io::{Read, Write};\n\nfn main() {\n"
                              '    let port = std::env::var("PORT").unwrap();\n'
                              '    let listener = std::net::TcpListener::bind(format!("0.0.0.0:{port}")).unwrap();\n'
                              "    for stream in listener.incoming() {\n        let mut stream = stream.unwrap();\n"
                              "        let _ = stream.read(&mut [0; 1024]);\n"
                              '        let said = format!("Hello {}", time::OffsetDateTime::UNIX_EPOCH.year());\n'
                              '        let _ = write!(stream, "HTTP/1.1 200 OK\\r\\nContent-Length: {}\\r\\n'
                              'Connection: close\\r\\n\\r\\n{said}", said.len());\n    }\n}\n'},
        make="cargo generate-lockfile", says="Hello 1970"),
    "rust-function": Project(make=f"cp -r {load.ROOT}/templates/rust-function/. .", says="", modes=("native",)),
    "dotnet": Project(make="dotnet new web --name app --output .", says="Hello World!"),
    "spring": Project(
        make="curl -fsS 'https://start.spring.io/starter.tgz?dependencies=web&type=maven-project' | tar xz && "
             "dir=$(dirname $(find src/main/java -name '*Application.java')) && "
             "{ grep ^package $dir/*Application.java; cat ../Home.java; } > $dir/Home.java",
        files={"../Home.java": "import org.springframework.web.bind.annotation.*;\n"
                               "import org.springframework.web.servlet.support.ServletUriComponentsBuilder;\n\n"
                               "@RestController\nclass Home {\n"
                               '    @GetMapping("/")\n    String home() {\n'
                               '        return "at " + ServletUriComponentsBuilder.fromCurrentRequest().toUriString();\n    }\n}\n'},
        says="at https://spring-"),
    "spring-gradle": Project(
        make="curl -fsS 'https://start.spring.io/starter.tgz?dependencies=web&type=gradle-project&javaVersion=21' | tar xz && "
             "dir=$(dirname $(find src/main/java -name '*Application.java')) && "
             "{ grep ^package $dir/*Application.java; cat ../Home.java; } > $dir/Home.java",
        files={"../Home.java": "import org.springframework.web.bind.annotation.*;\n"
                               "import org.springframework.web.servlet.support.ServletUriComponentsBuilder;\n\n"
                               "@RestController\nclass Home {\n"
                               '    @GetMapping("/")\n    String home() {\n'
                               '        return "at " + ServletUriComponentsBuilder.fromCurrentRequest().toUriString();\n    }\n}\n'},
        says="at https://spring-"),
    # Images, as they are written for Docker.
    "gradle-modules": Project(
        files={"settings.gradle": 'rootProject.name = "shop"\ninclude "words", "web"\n',
               "build.gradle": 'plugins {\n    id "org.springframework.boot" version "4.0.0" apply false\n}\n'
                               "subprojects {\n    repositories { mavenCentral() }\n}\n",
               "words/build.gradle": 'plugins { id "java-library" }\n',
               "words/src/main/java/words/Words.java": WORDS_MODULE,
               "web/build.gradle": 'plugins {\n    id "java"\n    id "org.springframework.boot"\n}\n'
                                   "dependencies {\n"
                                   "    implementation platform(org.springframework.boot.gradle.plugin.SpringBootPlugin.BOM_COORDINATES)\n"
                                   '    implementation "org.springframework.boot:spring-boot-starter-web"\n'
                                   '    implementation project(":words")\n}\n',
               "web/src/main/java/web/App.java": SPRING_MODULE},
        says="Hello modules"),
    "maven-modules": Project(
        files={"pom.xml": "<project>\n  <modelVersion>4.0.0</modelVersion>\n  <parent>\n"
                          "    <groupId>org.springframework.boot</groupId>\n"
                          "    <artifactId>spring-boot-starter-parent</artifactId>\n    <version>4.0.0</version>\n  </parent>\n"
                          "  <groupId>shop</groupId>\n  <artifactId>shop</artifactId>\n  <version>1</version>\n"
                          "  <packaging>pom</packaging>\n"
                          "  <modules>\n    <module>words</module>\n    <module>web</module>\n  </modules>\n</project>\n",
               "words/pom.xml": MAVEN_MODULE.format(name="words", more=""),
               "words/src/main/java/words/Words.java": WORDS_MODULE,
               "web/pom.xml": MAVEN_MODULE.format(
                   name="web",
                   more="  <dependencies>\n    <dependency>\n      <groupId>shop</groupId>\n"
                        "      <artifactId>words</artifactId>\n      <version>1</version>\n    </dependency>\n"
                        "    <dependency>\n      <groupId>org.springframework.boot</groupId>\n"
                        "      <artifactId>spring-boot-starter-web</artifactId>\n    </dependency>\n  </dependencies>\n"
                        "  <build>\n    <plugins>\n      <plugin>\n        <groupId>org.springframework.boot</groupId>\n"
                        "        <artifactId>spring-boot-maven-plugin</artifactId>\n      </plugin>\n    </plugins>\n  </build>\n"),
               "web/src/main/java/web/App.java": SPRING_MODULE},
        says="Hello modules"),
    "nginx": Project(
        files={"Dockerfile": "FROM nginx:alpine\nCOPY index.html /usr/share/nginx/html/\nEXPOSE 80\n", "index.html": "Hello nginx\n"},
        says="Hello nginx", modes=("container",)),
    "image-of-root": Project(
        files={"Dockerfile": DOCKERFILE_NODE.format(user=""), "server.js": WRITES}, says="user 10001", modes=("container",)),
    "image-elsewhere": Project(
        files={"docker/Dockerfile": DOCKERFILE_NODE.format(user="").replace("slim", "slim AS web", 1)
                                    + 'FROM web AS dev\nCMD ["false"]\n',
               "compose.yaml": "services:\n  web:\n    build: { context: ., dockerfile: docker/Dockerfile, target: web }\n",
               ".dockerignore": "docker\n", "server.js": WRITES},
        says="user 10001", modes=("container",)),
    "image-with-user": Project(
        files={"Dockerfile": DOCKERFILE_NODE.format(user="RUN chown node .\nUSER node\n"), "server.js": WRITES},
        says="user 1000", modes=("container",)),
}


class Frameworks(Load):
    """A hostrixd given real projects instead of a small program."""

    def prepare(self):
        self.config = self.folder / "hostrix.toml"
        key, mirror = self.folder / "app.pem", self.folder / "git"
        (mirror / "acme").mkdir(parents=True)
        load.run("openssl", "genrsa", "-out", str(key), "2048")
        github = load.Server(("127.0.0.1", 0), load.GitHub)
        load.threading.Thread(target=github.serve_forever, daemon=True).start()
        self.config.write_text(load.CONFIG.format(
            data=self.folder / "data", parallel=self.options.parallel, **self.ports, mirror=mirror,
            github=f"http://127.0.0.1:{github.server_port}", key=key, secret=load.WEBHOOKS))
        if any(PROJECTS[name].database for name in self.options.names or PROJECTS):
            with self.config.open("a") as config:
                config.write("[databases]\nenabled = true\n")
        self.program("--create-owner", EMAIL, "--name", "Owner", env={"HOSTRIX_OWNER_PASSWORD": PASSWORD})
        self.commits = {}

    def make(self, name):
        """Has the project `name` made, in a repository; why it is not."""
        project, top = PROJECTS[name], self.folder / "projects" / name
        folder = top / "app"
        folder.mkdir(parents=True)
        for file, text in project.files.items():
            (folder / file).parent.mkdir(parents=True, exist_ok=True)
            (folder / file).write_text(text)
        if project.make:
            made = subprocess.run(["bash", "-ec", project.make], cwd=folder, capture_output=True, text=True,
                                  stdin=subprocess.DEVNULL, timeout=900, env={**os.environ, "CI": "1"})
            if made.returncode:
                return (made.stdout + made.stderr)[-1500:]
        said = ""
        for table, given in (("build.env", dict(self.options.build_env)), ("env", project.env)):
            if given:
                said += f"[{table}]\n" + "".join(f"{key} = {json.dumps(value)}\n" for key, value in given.items())
        if said:
            (folder / "hostrix.toml").write_text(project.files.get("hostrix.toml", "") + said)
        shutil.rmtree(folder / ".git", ignore_errors=True)
        who = {f"GIT_{role}_{what}": value for role in ("AUTHOR", "COMMITTER")
               for what, value in (("NAME", "Trial"), ("EMAIL", "trial@example.com"))}
        git = lambda *words: load.run("git", *words, cwd=folder, env={**os.environ, **who})
        git("init", "-q", "-b", "main")
        git("add", "-A")
        git("commit", "-q", "-m", "As it was made")
        self.commits[name] = git("rev-parse", "HEAD").strip()
        for mode in project.modes:
            git("clone", "-q", "--bare", ".", str(self.folder / "git/acme" / f"{name}-{mode}.git"))
        return None

    def ask(self, app, path, follow=3):
        """What a visitor gets, led from page to page of the site at most `follow` times."""
        link = http.client.HTTPConnection("127.0.0.1", self.ports["proxy"], timeout=60)
        try:
            link.request("GET", path, headers={"host": f"{app}.apps.test", "accept": "text/html,*/*"})
            answer = link.getresponse()
            text = answer.read().decode(errors="replace")
            if PROJECTS[app.rpartition("-")[0]].to_https and answer.status in (301, 308):
                there = answer.getheader("location", "")
                return (200, text) if there == f"https://{app}.apps.test{path}" else (answer.status, there)
            there = answer.getheader("location", "")
            if follow and answer.status in (302, 303, 307) and there.startswith("/") and there != path:
                return self.ask(app, there, follow - 1)
            return answer.status, text
        except OSError as error:
            return 0, str(error)
        finally:
            link.close()

    def tried(self, name, mode, within=1500):
        """Deploys it: `None`, or what is wrong."""
        project, app = PROJECTS[name], f"{name}-{mode}"
        made, _ = self.api.good("POST", "/v1/apps", {"name": app, "repository": f"acme/{app}", "branch": "main"})
        at = f"/v1/apps/{made['id']}"
        self.api.good("POST", f"{at}/mode", {"mode": mode})
        self.pushed(f"acme/{app}", self.commits[name])
        wrong = self.deployed(at, 1, within)
        if project.keys:
            if "it asks for" not in (wrong or ""):
                return f"its keys are not asked for: {wrong}"
            self.api.good("POST", f"{at}/needs/keys", {})
            self.api.good("POST", f"{at}/environments/production/deploy", {})
            wrong = self.deployed(at, 2, within)
        if project.database:
            wrong = self.with_database(at, project.database)
        if project.accepted and not wrong:
            for key in project.accepted:
                self.api.good("PUT", f"{at}/needs/{key}", {"choice": "accepted"})
            self.api.good("POST", f"{at}/environments/production/deploy", {})
            wrong = self.deployed(at, 2, within)
        if wrong:
            return wrong
        if project.path is None:
            return None
        # The trial has no certificate: what depends on HTTPS says `http` here.
        expected = project.says
        # What runs beside the site has only just started.
        waits = 90 if "schedule" in project.files.get("hostrix.toml", "") else 20 if "Procfile" in project.files or project.accepted else 1
        for _ in range(waits):
            status, text = self.ask(app, project.path)
            if status == 200 and any(wanted in text for wanted in (expected, expected.replace("https", "http"))):
                return None
            time.sleep(1)
        return self.with_logs(at, f"{project.path} answers {status}: {text[:300]}")

    def with_database(self, at, key):
        """Has the database that the item `key` asks for made: `None`, or what is wrong."""
        own = lambda: next(
            (item.get("database") for item in self.api.good("GET", f"{at}/needs")[0]["items"] if item["key"] == key), None)
        offered = own()
        if not offered:
            return f"no database is offered for {key}"
        # The first application is put in the organisation made for it, the others in the same.
        where = {"organization": offered["organizations"][0]} if offered.get("organizations") else {}
        self.api.good("POST", f"{at}/needs/database", {"key": key, **where})
        until = time.monotonic() + 600
        while not own()["ready"]:
            if time.monotonic() > until:
                of = self.api.good("GET", "/v1/organizations")[0][0]["id"]
                states = self.api.good("GET", f"/v1/organizations/{of}/databases")[0]
                return f"its database is not ready in 10 minutes: {json.dumps(states)[:3000]}"
            time.sleep(2)
        return None

    def deployed(self, at, count, within):
        """Waits for the end of the deployment number `count`: `None`, or what is wrong."""
        until = time.monotonic() + within
        while True:
            time.sleep(2)
            said, _ = self.api.good("GET", f"{at}/deployments")
            if len(said) >= count and said[0]["status"] in ("succeeded", "failed", "cancelled"):
                break
            if time.monotonic() > until:
                return f"not deployed in {within} s"
        if said[0]["status"] != "succeeded":
            return self.with_logs(at, f"{said[0]['status']}: {said[0].get('error')}")
        return None

    def with_logs(self, at, why):
        status, lines, _ = self.api.call("GET", f"{at}/logs?limit=30")
        lines = [line.get("line", "") for line in lines] if status == 200 and isinstance(lines, list) else []
        return "\n".join([why, *(f"    | {line[:300]}" for line in lines)])


def main():
    words = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    words.add_argument("names", nargs="*", metavar="NAME", help="those to try; none: all")
    words.add_argument("--list", action="store_true", help="say their names, and stop")
    words.add_argument("--mode", choices=BOTH, action="append", help="natively or in a container; none: both")
    words.add_argument("--hostrixd", default=str(load.ROOT / "target/release/hostrixd"))
    words.add_argument("--parallel", type=int, default=2, help="builds at once")
    words.add_argument("--build-env", action="append", default=[], metavar="NAME=VALUE",
                       type=lambda text: tuple(text.split("=", 1)), help="for the builds of this machine alone")
    words.add_argument("--keep", type=pathlib.Path, help="work in this folder, and leave it")
    options = words.parse_args()
    if options.list:
        return print("\n".join(PROJECTS))
    names, modes = options.names or list(PROJECTS), options.mode or BOTH
    if unknown := [name for name in names if name not in PROJECTS]:
        raise SystemExit(f"unknown: {', '.join(unknown)} (--list says them)")
    wrong = 0
    # Stopped from outside, it still stops what it started.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("stopped"))
    with tempfile.TemporaryDirectory(prefix="hostrix-frameworks-", ignore_cleanup_errors=True) as folder:
        if options.keep:
            options.keep.mkdir(parents=True)
        trial = Frameworks((options.keep or pathlib.Path(folder)).resolve(), options)

        def one(name):
            mine = [mode for mode in PROJECTS[name].modes if mode in modes]
            if not mine:
                return []
            why = trial.make(name)
            if why:
                return [(name, "made", 0, why)]
            results = []
            for mode in mine:
                since = time.monotonic()
                why = trial.tried(name, mode)
                results.append((name, mode, time.monotonic() - since, why))
                say(f"{'✗' if why else '✓'} {name}, {mode}: {time.monotonic() - since:.0f} s")
            return results

        try:
            trial.prepare()
            trial.start()
            with concurrent.futures.ThreadPoolExecutor(options.parallel + 1) as pool:
                for results in pool.map(one, names):
                    for name, mode, took, why in results:
                        wrong += why is not None
                        print(f"{'✗' if why else '✓'} {name:16} {mode:10} {took:5.0f} s" + (f"\n{why}" if why else ""), flush=True)
            try:
                trial.stop()
            except subprocess.TimeoutExpired:
                wrong += 1
                print("✗ hostrixd did not stop", flush=True)
            if wrong:
                # What it said, but the requests: the folder goes with the trial.
                said = pathlib.Path(trial.log.name).read_text(errors="replace").splitlines()
                print("\n".join(["", "What hostrixd said last:", *(line[:400] for line in said[-150:])]), flush=True)
        finally:
            trial.end()
    if wrong:
        raise SystemExit(f"{wrong} not deployed as made")


if __name__ == "__main__":
    main()
